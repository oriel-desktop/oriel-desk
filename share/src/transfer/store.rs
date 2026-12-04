//! What arrives, on disk. Files are named by whoever sends them, so
//! nothing of the name is believed but the name, and nothing of the
//! folders they were sent in but each folder's name; and until a file is
//! whole it is a `.part`, which is removed if it never gets there.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{CWD, RenameFlags, renameat_with, statvfs};
use tokio::fs::{self, File, OpenOptions};
use tokio::io::AsyncWriteExt;

use super::Failure;

/// What a name is cut to, leaving room for what gets added to it.
const MAX_NAME: usize = 240;
/// How many folders deep what arrives may go; deeper ones are left out.
const MAX_DEPTH: usize = 16;

/// One name made safe: nothing hidden, nothing that is not printable,
/// and nothing at all if nothing is left.
fn clean(name: &str) -> Option<String> {
    let clean: String = name.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim().trim_start_matches('.').trim();
    if clean.is_empty() {
        return None;
    }
    let mut end = clean.len().min(MAX_NAME);
    while !clean.is_char_boundary(end) {
        end -= 1;
    }
    Some(clean[..end].to_owned())
}

/// A name of a file made safe to use in the download directory: no
/// directories, nothing hidden, nothing that is not printable.
pub fn safe_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    clean(last).unwrap_or_else(|| "file".to_owned())
}

/// Where a file goes under the download directory: the folders it was
/// sent in (`a/b`, from the folder that was chosen to send), each made
/// safe as a name is, then its own name. A folder of which nothing is
/// left, such as `..`, is left out, so it never leads out.
pub fn safe_path(folder: &str, name: &str) -> PathBuf {
    let mut path: PathBuf = folder
        .split(['/', '\\'])
        .filter_map(clean)
        .take(MAX_DEPTH)
        .collect();
    path.push(safe_name(name));
    path
}

/// The name to try after `name` is taken: `a.txt`, `a (1).txt`, `a (2).txt`.
fn numbered(name: &str, number: u32) -> String {
    if number == 0 {
        return name.to_owned();
    }
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => format!("{stem} ({number}).{extension}"),
        _ => format!("{name} ({number})"),
    }
}

/// Whether what is to arrive fits where it is to go.
pub fn has_room(directory: &Path, bytes: u64) -> io::Result<bool> {
    let space = statvfs(directory)?;
    Ok(space.f_bavail.saturating_mul(space.f_frsize) >= bytes)
}

/// A file on its way. Its `.part` is made when the first of it arrives,
/// so that a transfer of many files does not hold them all open, and
/// goes when this does, unless it was finished.
struct Part {
    /// The folder it goes in, and its name there.
    directory: PathBuf,
    name: String,
    size: u64,
    written: u64,
    open: Option<(File, PathBuf)>,
    finished: bool,
}

impl Drop for Part {
    fn drop(&mut self) {
        if !self.finished
            && let Some((_, path)) = &self.open
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// The files of one transfer.
pub struct Store {
    parts: HashMap<i64, Part>,
    /// The folders made for it, in the order they were made.
    folders: Vec<PathBuf>,
}

impl Store {
    /// Makes room for files, each as `(payload, path, size)` with the
    /// path from `safe_path`. Nothing is on disk before this, which is
    /// after they were accepted. Each folder that was sent is made anew,
    /// as `a (1)` if there is an `a` already, so that nothing arrives in
    /// a folder that was there before.
    pub async fn open(directory: &Path, files: &[(i64, PathBuf, u64)]) -> io::Result<Self> {
        fs::create_dir_all(directory).await?;
        let mut store = Self {
            parts: HashMap::new(),
            folders: Vec::new(),
        };
        let mut tops: HashMap<OsString, PathBuf> = HashMap::new();
        for (id, path, size) in files {
            let mut parts: Vec<_> = path
                .components()
                .filter_map(|part| match part {
                    Component::Normal(part) => Some(part.to_owned()),
                    _ => None,
                })
                .collect();
            let name = parts.pop().map_or_else(
                || "file".to_owned(),
                |name| name.to_string_lossy().into_owned(),
            );
            let mut folder = directory.to_owned();
            if let Some((top, inner)) = parts.split_first() {
                folder = match tops.get(top) {
                    Some(made) => made.clone(),
                    None => {
                        let made = store.make_new(directory, &top.to_string_lossy()).await?;
                        tops.insert(top.clone(), made.clone());
                        made
                    }
                };
                for part in inner {
                    folder.push(part);
                    match fs::create_dir(&folder).await {
                        Ok(()) => store.folders.push(folder.clone()),
                        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(error),
                    }
                }
            }
            let part = Part {
                directory: folder,
                name,
                size: *size,
                written: 0,
                open: None,
                finished: false,
            };
            store.parts.insert(*id, part);
        }
        Ok(store)
    }

    /// Makes a folder that was not there: `a`, `a (1)`, `a (2)`.
    async fn make_new(&mut self, directory: &Path, name: &str) -> io::Result<PathBuf> {
        for number in 0.. {
            let path = match number {
                0 => directory.join(name),
                _ => directory.join(format!("{name} ({number})")),
            };
            match fs::create_dir(&path).await {
                Ok(()) => {
                    self.folders.push(path.clone());
                    return Ok(path);
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        unreachable!("the numbers do not run out before the disk does")
    }

    /// Writes a chunk, and gives where the file is once it is whole.
    pub async fn write(
        &mut self,
        id: i64,
        offset: i64,
        body: &[u8],
        last: bool,
    ) -> Result<Option<PathBuf>, Failure> {
        let part = self
            .parts
            .get_mut(&id)
            .ok_or_else(|| Failure::new("a file nobody announced"))?;
        if u64::try_from(offset).ok() != Some(part.written) {
            return Err(Failure::new("a chunk of a file out of place"));
        }
        let written = part.written + body.len() as u64;
        if written > part.size {
            return Err(Failure::new("more of a file than was announced"));
        }
        if part.open.is_none() {
            part.open = Some(create_part(&part.directory, &part.name).await?);
        }
        let (file, _) = part.open.as_mut().expect("it was just opened");
        file.write_all(body).await?;
        part.written = written;
        if !last {
            return Ok(None);
        }
        if part.written != part.size {
            return Err(Failure::new("less of a file than was announced"));
        }
        file.flush().await?;
        let path = keep(part)?;
        self.parts.remove(&id);
        Ok(Some(path))
    }

    /// Whether every file has arrived.
    pub fn is_finished(&self) -> bool {
        self.parts.is_empty()
    }
}

/// What is left of a transfer that did not finish is what did: the
/// files that are not whole go, and the folders that are left empty.
impl Drop for Store {
    fn drop(&mut self) {
        self.parts.clear();
        for folder in self.folders.iter().rev() {
            let _ = std::fs::remove_dir(folder);
        }
    }
}

async fn create_part(directory: &Path, name: &str) -> io::Result<(File, PathBuf)> {
    for number in 0.. {
        let path = directory.join(format!("{}.part", numbered(name, number)));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .await
        {
            Ok(file) => return Ok((file, path)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    unreachable!("the numbers do not run out before the disk does")
}

/// Gives a whole file its name, never in place of another file.
fn keep(part: &mut Part) -> io::Result<PathBuf> {
    let Some((_, from)) = &part.open else {
        unreachable!("only what was written is kept")
    };
    for number in 0.. {
        let path = part.directory.join(numbered(&part.name, number));
        match renameat_with(CWD, from, CWD, &path, RenameFlags::NOREPLACE) {
            Ok(()) => {
                part.finished = true;
                return Ok(path);
            }
            Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
    }
    unreachable!("the numbers do not run out before the disk does")
}

/// Moves a whole file that came another way to where it belongs, under
/// the name it arrived with. Across filesystems that takes a copy.
pub async fn claim(file: &Path, directory: &Path, name: &str) -> io::Result<PathBuf> {
    let name = safe_name(name);
    fs::create_dir_all(directory).await?;
    let (mut target, path) = create_part(directory, &name).await?;
    let mut part = Part {
        directory: directory.to_owned(),
        name,
        size: 0,
        written: 0,
        open: Some((target.try_clone().await?, path.clone())),
        finished: false,
    };
    match renameat_with(CWD, file, CWD, &path, RenameFlags::empty()) {
        Ok(()) => {}
        Err(rustix::io::Errno::XDEV) => {
            let mut source = File::open(file).await?;
            tokio::io::copy(&mut source, &mut target).await?;
            target.flush().await?;
            fs::remove_file(file).await?;
        }
        Err(error) => return Err(error.into()),
    }
    keep(&mut part)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory of its own, which goes when this does.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("oriel-share-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<_> = std::fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn names_cannot_leave_the_directory() {
        assert_eq!(safe_name("../../.ssh/authorized_keys"), "authorized_keys");
        assert_eq!(safe_name("/etc/passwd"), "passwd");
        assert_eq!(safe_name("..\\..\\windows\\evil.exe"), "evil.exe");
        assert_eq!(safe_name(".."), "file");
        assert_eq!(safe_name("/"), "file");
    }

    #[test]
    fn names_are_not_hidden_or_full_of_control_characters() {
        assert_eq!(safe_name(".bashrc"), "bashrc");
        assert_eq!(safe_name("a\nb\0c.txt"), "abc.txt");
        assert_eq!(safe_name(""), "file");
        assert_eq!(safe_name("  . "), "file");
    }

    #[test]
    fn long_names_are_cut_between_characters() {
        let name = safe_name(&"文".repeat(200));
        assert!(name.len() <= MAX_NAME && name.chars().all(|c| c == '文'));
    }

    #[test]
    fn folders_cannot_lead_out_or_be_hidden() {
        assert_eq!(safe_path("test/sub", "a.jpg"), Path::new("test/sub/a.jpg"));
        assert_eq!(safe_path("", "a.jpg"), Path::new("a.jpg"));
        assert_eq!(
            safe_path("/../../.ssh", "authorized_keys"),
            Path::new("ssh/authorized_keys")
        );
        assert_eq!(safe_path("a\\..\\b//.", "../c"), Path::new("a/b/c"));
        assert_eq!(
            safe_path(&"a/".repeat(100), "c").components().count(),
            MAX_DEPTH + 1
        );
    }

    #[tokio::test]
    async fn folders_are_made_anew() {
        let scratch = Scratch::new("folders");
        std::fs::create_dir(scratch.0.join("test")).unwrap();
        std::fs::write(scratch.0.join("test/a.jpg"), "mine").unwrap();
        let files = [
            (1, safe_path("test", "a.jpg"), 1),
            (2, safe_path("test/sub", "b.jpg"), 1),
        ];
        let mut store = Store::open(&scratch.0, &files).await.unwrap();
        let a = store.write(1, 0, b"1", true).await.unwrap().unwrap();
        let b = store.write(2, 0, b"2", true).await.unwrap().unwrap();
        assert_eq!(a, scratch.0.join("test (1)/a.jpg"));
        assert_eq!(b, scratch.0.join("test (1)/sub/b.jpg"));
        drop(store);
        assert_eq!(scratch.names(), ["test", "test (1)"]);
        assert_eq!(
            std::fs::read(scratch.0.join("test/a.jpg")).unwrap(),
            b"mine"
        );
    }

    #[tokio::test]
    async fn folders_left_empty_go() {
        let scratch = Scratch::new("empty");
        let files = [
            (1, safe_path("test", "a.jpg"), 1),
            (2, safe_path("test/sub", "b.jpg"), 2),
        ];
        let mut store = Store::open(&scratch.0, &files).await.unwrap();
        store.write(1, 0, b"1", true).await.unwrap();
        store.write(2, 0, b"2", false).await.unwrap();
        drop(store);
        assert_eq!(scratch.names(), ["test"]);
        let left: Vec<_> = std::fs::read_dir(scratch.0.join("test"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["a.jpg"]);

        let store = Store::open(&scratch.0, &files[1..]).await.unwrap();
        drop(store);
        assert_eq!(scratch.names(), ["test"]);
    }

    #[test]
    fn numbers_go_before_the_extension() {
        assert_eq!(numbered("a.txt", 0), "a.txt");
        assert_eq!(numbered("a.txt", 2), "a (2).txt");
        assert_eq!(numbered("a", 1), "a (1)");
    }

    #[tokio::test]
    async fn a_file_is_a_part_until_it_is_whole() {
        let scratch = Scratch::new("whole");
        let mut store = Store::open(&scratch.0, &[(1, "a.txt".into(), 5)])
            .await
            .unwrap();
        assert!(scratch.names().is_empty());
        assert_eq!(store.write(1, 0, b"hel", false).await.unwrap(), None);
        assert_eq!(scratch.names(), ["a.txt.part"]);
        let path = store.write(1, 3, b"lo", true).await.unwrap().unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"hello");
        assert_eq!(scratch.names(), ["a.txt"]);
        assert!(store.is_finished());
    }

    #[tokio::test]
    async fn nothing_is_left_of_a_file_that_never_arrived() {
        let scratch = Scratch::new("left");
        let mut store = Store::open(&scratch.0, &[(1, "a.txt".into(), 5)])
            .await
            .unwrap();
        store.write(1, 0, b"he", false).await.unwrap();
        drop(store);
        assert!(scratch.names().is_empty());
    }

    #[tokio::test]
    async fn a_file_is_never_written_over() {
        let scratch = Scratch::new("over");
        std::fs::write(scratch.0.join("a.txt"), "mine").unwrap();
        let mut store = Store::open(&scratch.0, &[(1, "a.txt".into(), 2)])
            .await
            .unwrap();
        let path = store.write(1, 0, b"hi", true).await.unwrap().unwrap();
        assert_eq!(path.file_name().unwrap(), "a (1).txt");
        assert_eq!(std::fs::read(scratch.0.join("a.txt")).unwrap(), b"mine");
    }

    #[tokio::test]
    async fn two_files_of_one_name_both_arrive() {
        let scratch = Scratch::new("two");
        let files = [(1, "a.txt".into(), 1), (2, "a.txt".into(), 1)];
        let mut store = Store::open(&scratch.0, &files).await.unwrap();
        store.write(1, 0, b"1", true).await.unwrap();
        store.write(2, 0, b"2", true).await.unwrap();
        assert_eq!(scratch.names(), ["a (1).txt", "a.txt"]);
    }

    #[tokio::test]
    async fn no_more_and_no_less_than_was_announced() {
        let scratch = Scratch::new("size");
        let mut store = Store::open(&scratch.0, &[(1, "a".into(), 2)])
            .await
            .unwrap();
        assert!(store.write(1, 0, b"abc", false).await.is_err());
        assert!(store.write(1, 0, b"a", true).await.is_err());
    }

    #[tokio::test]
    async fn chunks_out_of_place_and_unknown_files_are_refused() {
        let scratch = Scratch::new("place");
        let mut store = Store::open(&scratch.0, &[(1, "a".into(), 9)])
            .await
            .unwrap();
        assert!(store.write(1, 4, b"a", false).await.is_err());
        assert!(store.write(1, -1, b"a", false).await.is_err());
        assert!(store.write(2, 0, b"a", false).await.is_err());
    }

    #[tokio::test]
    async fn what_came_another_way_gets_its_name_and_takes_no_others_place() {
        let scratch = Scratch::new("claim");
        let arrived = scratch.0.join("arrived");
        std::fs::write(&arrived, "theirs").unwrap();
        std::fs::write(scratch.0.join("a.txt"), "mine").unwrap();
        let path = claim(&arrived, &scratch.0, "../a.txt").await.unwrap();
        assert_eq!(path.file_name().unwrap(), "a (1).txt");
        assert_eq!(std::fs::read(path).unwrap(), b"theirs");
        assert_eq!(scratch.names(), ["a (1).txt", "a.txt"]);
    }

    #[test]
    fn there_is_no_room_for_everything() {
        assert!(!has_room(Path::new("/"), u64::MAX).unwrap());
        assert!(has_room(Path::new("/"), 0).unwrap());
    }
}
