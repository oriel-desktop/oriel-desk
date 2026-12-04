//! What kind of file a file is, by its name, and the icon of that kind,
//! as shared-mime-info says them: `mime/globs2` (the type by the end of
//! the name, the heaviest and then the longest pattern first), `mime/icons`
//! and `mime/generic-icons` (the icon of a type), in each data directory.
//! Read once, by the thread that lists the desktop. The file's contents
//! are never looked at: a file named so as to be another kind shows as
//! that kind, as it does in most file managers' lists.

use std::collections::HashMap;
use std::path::PathBuf;

/// One pattern of `globs2`.
struct Glob {
    weight: u32,
    mime: String,
    /// `*.tar.gz` as `.tar.gz`, else the whole name.
    pattern: String,
    suffix: bool,
    /// The `cs` flag: the case of the name counts.
    case: bool,
}

#[derive(Default)]
pub struct Kinds {
    globs: Vec<Glob>,
    icons: HashMap<String, String>,
    generic: HashMap<String, String>,
}

impl Kinds {
    pub fn read(dirs: &[PathBuf]) -> Kinds {
        let mut k = Kinds::default();
        // The first directory says it first; a later one does not undo it.
        for dir in dirs.iter().rev() {
            let dir = dir.join("mime");
            if let Ok(text) = std::fs::read_to_string(dir.join("globs2")) {
                k.globs.extend(text.lines().filter_map(glob));
            }
            for (file, map) in [("icons", &mut k.icons), ("generic-icons", &mut k.generic)] {
                if let Ok(text) = std::fs::read_to_string(dir.join(file)) {
                    map.extend(text.lines().filter_map(|l| {
                        let (mime, icon) = l.split_once(':')?;
                        Some((mime.to_owned(), icon.to_owned()))
                    }));
                }
            }
        }
        order(&mut k.globs);
        k
    }

    /// The type a file of that name is, as far as its name tells.
    pub fn mime(&self, name: &str) -> Option<&str> {
        let lower = name.to_lowercase();
        self.globs
            .iter()
            .find(|g| {
                let name = if g.case { name } else { &lower };
                if g.suffix {
                    name.len() > g.pattern.len() && name.ends_with(&g.pattern)
                } else {
                    name == g.pattern
                }
            })
            .map(|g| g.mime.as_str())
    }

    /// The names an icon of that type may have in the icon theme, the
    /// best first.
    pub fn icons(&self, mime: &str) -> Vec<String> {
        let mut names = Vec::new();
        names.extend(self.icons.get(mime).cloned());
        names.push(mime.replace('/', "-"));
        names.extend(self.generic.get(mime).cloned());
        if let Some((media, _)) = mime.split_once('/') {
            names.push(format!("{media}-x-generic"));
        }
        names.push("text-x-generic".into());
        names
    }
}

/// The heaviest patterns first, and of those the longest, so that
/// `*.tar.gz` is found before `*.gz`.
fn order(globs: &mut [Glob]) {
    globs.sort_by_key(|g| std::cmp::Reverse((g.weight, g.pattern.len())));
}

/// A line of `globs2`, `weight:type:pattern[:flags]`, if it is one this
/// can match: a name, or `*` and an ending with no other wildcard.
fn glob(line: &str) -> Option<Glob> {
    if line.starts_with('#') {
        return None;
    }
    let mut parts = line.split(':');
    let weight = parts.next()?.parse().ok()?;
    let mime = parts.next()?.to_owned();
    let raw = parts.next()?;
    let case = parts
        .next()
        .is_some_and(|f| f.split(',').any(|f| f == "cs"));
    let (suffix, rest) = match raw.strip_prefix('*') {
        Some(rest) => (true, rest),
        None => (false, raw),
    };
    if rest.is_empty() || rest.contains(['*', '?', '[']) {
        return None;
    }
    let pattern = if case {
        rest.to_owned()
    } else {
        rest.to_lowercase()
    };
    Some(Glob {
        weight,
        mime,
        pattern,
        suffix,
        case,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn by_name() {
        let mut k = Kinds {
            globs: [
                "50:application/gzip:*.gz",
                "50:application/x-compressed-tar:*.tar.gz",
                "50:text/x-makefile:Makefile:cs",
                "50:image/png:*.png",
                "50:text/x-c:*.[ch]",
            ]
            .into_iter()
            .filter_map(glob)
            .collect(),
            ..Kinds::default()
        };
        order(&mut k.globs);
        assert_eq!(k.mime("a.tar.gz"), Some("application/x-compressed-tar"));
        assert_eq!(k.mime("a.gz"), Some("application/gzip"));
        assert_eq!(k.mime("Photo.PNG"), Some("image/png"));
        assert_eq!(k.mime("Makefile"), Some("text/x-makefile"));
        assert_eq!(k.mime("makefile"), None);
        assert_eq!(k.mime(".png"), None);
        assert_eq!(k.mime("a.c"), None);
        assert_eq!(k.icons("image/png")[0], "image-png");
    }
}
