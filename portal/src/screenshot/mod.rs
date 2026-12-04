//! Pictures of the screen for programs: the portal's `Screenshot`, and
//! its `PickColor`, the colour of one point of the screen.
//!
//! Every screen is drawn by oriel (`screenshot`, without the cursor) the
//! moment a program asks, before anything else is shown. What is wanted
//! of it is then cut out here: the whole desktop, the window that has the
//! focus, or a piece the user chooses through `oriel-portal-ask`
//! ([`crate::ask`]), which stills the screens as they were and answers
//! where it is (`screenshot` and `pick-color` questions). Since what was
//! drawn is what the user saw stilled, whatever is shown on top while
//! they choose is not in it. When the user cannot be asked, the program
//! gets nothing.
//!
//! The picture is a PNG kept under the runtime directory, which the
//! program is told the URI of; the portal hands it on to a program in a
//! sandbox. They go with the session, and before then once an hour old:
//! the program is to have read it by then.
//!
//! The portal itself asks the user before a program may have a picture
//! without choosing it, so that is not asked again here. The files are
//! read and the PNG made on the daemon's one thread, which stands still
//! for that long: a part of a second, now and then.

pub mod bus;

use std::collections::HashMap;
use std::io::BufWriter;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use zbus::zvariant::OwnedObjectPath;

use crate::ask::{Owner, Questions};
use crate::ipc::Refusal;
use crate::oriel::Oriel;

/// What the portal is told.
const CANCELLED: u32 = 1;
const FAILED: u32 = 2;

/// What a picture can be of: every screen, a window the user chooses, a
/// piece the user chooses, the window that has the focus.
pub const SCREEN: u32 = 1;
pub const WINDOW: u32 = 2;
pub const AREA: u32 = 4;
pub const ACTIVE: u32 = 8;
pub const TARGETS: u32 = SCREEN | WINDOW | AREA | ACTIVE;

/// How long a picture is kept for the program to read.
const KEPT: Duration = Duration::from_secs(60 * 60);

/// What is asked of this part from the bus.
pub enum Call {
    /// A picture: answered with its URI once there is one.
    Take {
        request: OwnedObjectPath,
        app: String,
        /// Whether the user is to choose what it is of.
        interactive: bool,
        /// What it is to be of, as `TARGETS` says it, if the program said.
        target: Option<u32>,
        done: oneshot::Sender<Result<String, u32>>,
    },
    /// The colour of a point the user chooses, red, green and blue from
    /// 0 to 1.
    Pick {
        request: OwnedObjectPath,
        app: String,
        done: oneshot::Sender<Result<[f64; 3], u32>>,
    },
    /// The portal closed the request: the program no longer waits.
    Close {
        request: OwnedObjectPath,
        done: oneshot::Sender<()>,
    },
}

/// A screen as oriel tells of it.
#[derive(Deserialize)]
struct Output {
    name: String,
    /// Where it is on the desktop and how big: x, y, width, height.
    rect: [i32; 4],
}

/// A screen as it was drawn: where it is on the desktop, and its pixels,
/// red, green and blue, row by row from the top.
struct Screen {
    rect: [i32; 4],
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

impl Screen {
    /// The pixel under a point of the desktop, if it is on this screen.
    fn pixel(&self, x: f64, y: f64) -> Option<&[u8]> {
        let [left, top, width, height] = self.rect.map(f64::from);
        if x < left || y < top || x >= left + width || y >= top + height {
            return None;
        }
        let column = ((x - left) * self.width as f64 / width) as usize;
        let row = ((y - top) * self.height as f64 / height) as usize;
        let at = (row.min(self.height - 1) * self.width + column.min(self.width - 1)) * 3;
        self.rgb.get(at..at + 3)
    }

    /// How many pixels it has to a logical one.
    fn scale(&self) -> f64 {
        self.width as f64 / f64::from(self.rect[2])
    }
}

/// What waits on the user's answer.
enum Waiting {
    Take(oneshot::Sender<Result<String, u32>>),
    Pick(oneshot::Sender<Result<[f64; 3], u32>>),
}

impl Waiting {
    fn fail(self, response: u32) {
        match self {
            Waiting::Take(done) => drop(done.send(Err(response))),
            Waiting::Pick(done) => drop(done.send(Err(response))),
        }
    }
}

/// A request the user is asked of, with the screens as they were.
struct Asked {
    question: u64,
    screens: Vec<Screen>,
    waiting: Waiting,
}

pub struct Screenshots {
    /// Where the pictures are kept.
    dir: PathBuf,
    asked: HashMap<OwnedObjectPath, Asked>,
    /// How many pictures were made, to tell them apart.
    made: u64,
}

impl Screenshots {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            asked: HashMap::new(),
            made: 0,
        }
    }

    pub async fn call(
        &mut self,
        call: Call,
        oriel: &mut Oriel,
        questions: &mut Questions,
    ) {
        match call {
            Call::Take {
                request,
                app,
                interactive,
                target,
                done,
            } => {
                let target = target.unwrap_or(if interactive { WINDOW | AREA } else { SCREEN });
                let screens = match self.draw(oriel).await {
                    Ok(screens) => screens,
                    Err(err) => {
                        eprintln!("{app}: the screens are not drawn: {err}");
                        let _ = done.send(Err(FAILED));
                        return;
                    }
                };
                let rect = match target {
                    SCREEN => bounds(&screens),
                    ACTIVE => match focused(oriel).await {
                        Ok(rect) => rect,
                        Err(err) => {
                            eprintln!("{app}: no window is pictured: {err}");
                            let _ = done.send(Err(FAILED));
                            return;
                        }
                    },
                    _ => {
                        let choose = match target {
                            WINDOW => "window",
                            AREA => "area",
                            _ => "any",
                        };
                        let about = json!({"kind": "screenshot", "app": app, "choose": choose});
                        let waiting = Waiting::Take(done);
                        self.ask(request, about, screens, waiting, questions);
                        return;
                    }
                };
                let _ = done.send(self.keep(&screens, rect).map_err(|err| {
                    eprintln!("{app}: the screenshot is not kept: {err}");
                    FAILED
                }));
            }
            Call::Pick { request, app, done } => match self.draw(oriel).await {
                Ok(screens) => {
                    let about = json!({"kind": "pick-color", "app": app});
                    let waiting = Waiting::Pick(done);
                    self.ask(request, about, screens, waiting, questions);
                }
                Err(err) => {
                    eprintln!("{app}: the screens are not drawn: {err}");
                    let _ = done.send(Err(FAILED));
                }
            },
            Call::Close { request, done } => {
                if let Some(asked) = self.asked.remove(&request) {
                    questions.withdraw(asked.question);
                    asked.waiting.fail(CANCELLED);
                }
                let _ = done.send(());
            }
        }
    }

    /// Asks the user where, for a request, with the screens it is to be
    /// cut from; nobody there to ask fails it.
    fn ask(
        &mut self,
        request: OwnedObjectPath,
        about: Value,
        screens: Vec<Screen>,
        waiting: Waiting,
        questions: &mut Questions,
    ) {
        let owner = Owner::Screenshot(request.clone());
        let Some(question) = questions.ask(about, owner) else {
            eprintln!("the user cannot be asked where on the screen");
            waiting.fail(FAILED);
            return;
        };
        let asked = Asked {
            question,
            screens,
            waiting,
        };
        self.asked.insert(request, asked);
    }

    /// The user answered where, or did not in time: `{"rect": [x, y,
    /// width, height]}` for a picture, `{"point": [x, y]}` for a colour,
    /// on the desktop. What is wrong fails the request all the same.
    pub fn answered(
        &mut self,
        request: &OwnedObjectPath,
        allow: bool,
        choice: Option<&Value>,
    ) -> Result<(), Refusal> {
        let Some(asked) = self.asked.remove(request) else {
            return Ok(());
        };
        if !allow {
            asked.waiting.fail(CANCELLED);
            return Ok(());
        }
        let numbers = |key: &str| -> Option<Vec<f64>> {
            let numbers = choice?.get(key)?.as_array()?;
            numbers.iter().map(Value::as_f64).collect()
        };
        match asked.waiting {
            Waiting::Take(done) => {
                let rect = numbers("rect").and_then(|rect| match rect[..] {
                    [x, y, width, height] if width >= 1.0 && height >= 1.0 => {
                        Some([x, y, width, height].map(|n| n.round() as i32))
                    }
                    _ => None,
                });
                let Some(rect) = rect.filter(|&rect| over(&asked.screens, rect).next().is_some())
                else {
                    let _ = done.send(Err(FAILED));
                    return Err(Refusal::bad_request(
                        "a screenshot is of a \"rect\" of the desktop that is on a screen",
                    ));
                };
                let _ = done.send(self.keep(&asked.screens, rect).map_err(|err| {
                    eprintln!("the screenshot is not kept: {err}");
                    FAILED
                }));
            }
            Waiting::Pick(done) => {
                let pixel = numbers("point").and_then(|point| match point[..] {
                    [x, y] => asked.screens.iter().find_map(|screen| screen.pixel(x, y)),
                    _ => None,
                });
                let Some(pixel) = pixel else {
                    let _ = done.send(Err(FAILED));
                    return Err(Refusal::bad_request(
                        "a colour is of a \"point\" of the desktop that is on a screen",
                    ));
                };
                let _ = done.send(Ok([0, 1, 2].map(|at| f64::from(pixel[at]) / 255.0)));
            }
        }
        Ok(())
    }

    /// Has oriel draw every screen, without the cursor, into a file here,
    /// and reads them back.
    async fn draw(&self, oriel: &mut Oriel) -> Result<Vec<Screen>, String> {
        let mut answer = oriel.ask(json!({"do": "outputs"})).await?;
        let outputs: Vec<Output> =
            serde_json::from_value(answer["outputs"].take()).map_err(|err| err.to_string())?;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)
            .map_err(|err| format!("{}: {err}", self.dir.display()))?;
        let mut screens = Vec::with_capacity(outputs.len());
        for (number, output) in outputs.into_iter().enumerate() {
            let path = self.dir.join(format!(".screen-{number}.ppm"));
            let request = json!({
                "do": "screenshot",
                "output": output.name,
                "path": path.to_string_lossy(),
                "cursor": false,
            });
            let drawn = oriel.ask(request).await;
            let read = drawn.and_then(|_| {
                std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))
            });
            let _ = std::fs::remove_file(&path);
            let (width, height, rgb) = ppm(read?)
                .ok_or_else(|| format!("what {} is drawn as is no picture", output.name))?;
            let [_, _, logical_width, logical_height] = output.rect;
            if logical_width <= 0 || logical_height <= 0 {
                continue;
            }
            screens.push(Screen {
                rect: output.rect,
                width,
                height,
                rgb,
            });
        }
        if screens.is_empty() {
            return Err("there is no screen".into());
        }
        Ok(screens)
    }

    /// Cuts a piece of the desktop out of the screens, keeps it as a PNG
    /// and gives its URI.
    fn keep(&mut self, screens: &[Screen], rect: [i32; 4]) -> Result<String, String> {
        self.tidy();
        let (width, height, rgba) = cut(screens, rect);
        self.made += 1;
        let name = format!("screenshot-{}-{}.png", crate::store::now(), self.made);
        let path = self.dir.join(name);
        write_png(&path, width, height, &rgba)
            .map_err(|err| format!("{}: {err}", path.display()))?;
        Ok(uri(&path))
    }

    /// Deletes the pictures kept for longer than they are for.
    fn tidy(&self) {
        let Ok(kept) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let now = SystemTime::now();
        for file in kept.flatten() {
            let made = file.metadata().and_then(|about| about.modified());
            let old = made.is_ok_and(|made| now.duration_since(made).unwrap_or_default() > KEPT);
            if old {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }
}

/// Where the window that has the focus is.
async fn focused(oriel: &mut Oriel) -> Result<[i32; 4], String> {
    let windows = oriel.ask(json!({"do": "windows"})).await?;
    let windows = windows.as_array().into_iter().flatten();
    let focused = windows
        .filter(|window| window["focused"] == true && window["minimized"] != true)
        .find_map(|window| serde_json::from_value(window["rect"].clone()).ok());
    focused.ok_or_else(|| "no window has the focus".into())
}

/// The screens a piece of the desktop is on, at least in part.
fn over(screens: &[Screen], rect: [i32; 4]) -> impl Iterator<Item = &Screen> {
    screens
        .iter()
        .filter(move |screen| intersection(screen.rect, rect).is_some())
}

fn intersection(a: [i32; 4], b: [i32; 4]) -> Option<[i32; 4]> {
    let left = a[0].max(b[0]);
    let top = a[1].max(b[1]);
    let right = (a[0] + a[2]).min(b[0] + b[2]);
    let bottom = (a[1] + a[3]).min(b[1] + b[3]);
    (right > left && bottom > top).then_some([left, top, right - left, bottom - top])
}

/// The whole desktop: the box around every screen.
fn bounds(screens: &[Screen]) -> [i32; 4] {
    let left = screens.iter().map(|s| s.rect[0]).min().unwrap_or(0);
    let top = screens.iter().map(|s| s.rect[1]).min().unwrap_or(0);
    let right = screens
        .iter()
        .map(|s| s.rect[0] + s.rect[2])
        .max()
        .unwrap_or(0);
    let bottom = screens
        .iter()
        .map(|s| s.rect[1] + s.rect[3])
        .max()
        .unwrap_or(0);
    [left, top, right - left, bottom - top]
}

/// A piece of the desktop as it was on the screens, its width, height
/// and pixels, red, green, blue and alpha. It has as many pixels as the
/// sharpest screen it is on gives, so that one on a single screen is as
/// that screen has it, and one across screens of other scales has those
/// made larger. What no screen shows is left clear.
fn cut(screens: &[Screen], rect: [i32; 4]) -> (usize, usize, Vec<u8>) {
    let scale = over(screens, rect).map(Screen::scale).fold(0.0, f64::max);
    let [left, top, logical_width, logical_height] = rect.map(f64::from);
    let width = ((logical_width * scale).round() as usize).max(1);
    let height = ((logical_height * scale).round() as usize).max(1);
    let mut rgba = vec![0; width * height * 4];
    for screen in over(screens, rect) {
        let Some([x, y, w, h]) = intersection(screen.rect, rect) else {
            continue;
        };
        // The pixels of the piece this screen has some of.
        let span = |from: i32, length: i32, start: f64, most: usize| {
            let first = ((f64::from(from) - start) * scale).floor() as usize;
            let last = ((f64::from(from + length) - start) * scale).ceil() as usize;
            first..last.min(most)
        };
        for row in span(y, h, top, height) {
            let at_y = top + (row as f64 + 0.5) / scale;
            for column in span(x, w, left, width) {
                let at_x = left + (column as f64 + 0.5) / scale;
                if let Some(pixel) = screen.pixel(at_x, at_y) {
                    let at = (row * width + column) * 4;
                    rgba[at..at + 3].copy_from_slice(pixel);
                    rgba[at + 3] = 255;
                }
            }
        }
    }
    (width, height, rgba)
}

/// The width, height and pixels of a binary PPM, as oriel writes one.
fn ppm(file: Vec<u8>) -> Option<(usize, usize, Vec<u8>)> {
    // The magic number, width, height and largest value, each followed by
    // one blank, then the pixels.
    let mut fields = Vec::with_capacity(4);
    let mut at = 0;
    while fields.len() < 4 {
        while file.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        let start = at;
        while !file.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        fields.push(std::str::from_utf8(&file[start..at]).ok()?);
        at += 1;
    }
    let [magic, width, height, most] = fields[..] else {
        return None;
    };
    let (width, height): (usize, usize) = (width.parse().ok()?, height.parse().ok()?);
    if magic != "P6" || most != "255" || width == 0 || height == 0 {
        return None;
    }
    let mut rgb = file;
    rgb.drain(..at);
    (rgb.len() == width * height * 3).then_some((width, height, rgb))
}

fn write_png(path: &Path, width: usize, height: usize, rgba: &[u8]) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|err| err.to_string())?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    // Made on the daemon's one thread: soon rather than small.
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(|err| err.to_string())?;
    writer
        .write_image_data(rgba)
        .map_err(|err| err.to_string())?;
    writer.finish().map_err(|err| err.to_string())
}

/// The `file://` URI of a path, with what may not be in one written as
/// `%xx`.
fn uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;

    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A screen whose pixels say where they are: red the column, green
    /// the row, blue which screen.
    fn screen(rect: [i32; 4], scale: usize, which: u8) -> Screen {
        let (width, height) = (rect[2] as usize * scale, rect[3] as usize * scale);
        let mut rgb = Vec::with_capacity(width * height * 3);
        for row in 0..height {
            for column in 0..width {
                rgb.extend([column as u8, row as u8, which]);
            }
        }
        Screen {
            rect,
            width,
            height,
            rgb,
        }
    }

    #[test]
    fn a_piece_of_one_screen_is_as_it_has_it() {
        let screens = [screen([0, 0, 40, 30], 1, 1), screen([40, 0, 20, 10], 2, 2)];
        let (width, height, rgba) = cut(&screens, [42, 1, 5, 4]);
        assert_eq!((width, height), (10, 8));
        assert_eq!(&rgba[..4], [4, 2, 2, 255]);
        let last = rgba.len() - 4;
        assert_eq!(&rgba[last..], [13, 9, 2, 255]);
    }

    #[test]
    fn the_whole_desktop_is_at_the_sharpest_scale_and_clear_where_nothing_is() {
        let screens = [screen([0, 0, 40, 30], 1, 1), screen([40, 0, 20, 10], 2, 2)];
        let rect = bounds(&screens);
        assert_eq!(rect, [0, 0, 60, 30]);
        let (width, height, rgba) = cut(&screens, rect);
        assert_eq!((width, height), (120, 60));
        let at = |x: usize, y: usize| &rgba[(y * width + x) * 4..][..4];
        // The first screen made twice as large.
        assert_eq!(at(3, 5), [1, 2, 1, 255]);
        assert_eq!(at(80, 0), [0, 0, 2, 255]);
        assert_eq!(at(119, 19), [39, 19, 2, 255]);
        // Below the second screen there is none.
        assert_eq!(at(100, 40), [0, 0, 0, 0]);
    }

    #[test]
    fn a_pixel_is_found_on_its_screen() {
        let screens = [screen([0, 0, 40, 30], 1, 1), screen([40, 0, 20, 10], 2, 2)];
        let found = screens.iter().find_map(|screen| screen.pixel(45.5, 3.0));
        assert_eq!(found, Some(&[11, 6, 2][..]));
        assert!(
            screens
                .iter()
                .all(|screen| screen.pixel(50.0, 20.0).is_none())
        );
    }

    #[test]
    fn ppm_is_read_as_oriel_writes_it() {
        let mut file = b"P6\n2 1\n255\n".to_vec();
        file.extend([1, 2, 3, 4, 5, 6]);
        assert_eq!(ppm(file), Some((2, 1, vec![1, 2, 3, 4, 5, 6])));
        assert_eq!(ppm(b"P6\n2 1\n255\n\x01".to_vec()), None);
        assert_eq!(ppm(b"P5\n1 1\n255\nx".to_vec()), None);
    }

    #[test]
    fn uris_say_paths_with_what_may_not_be_in_one_escaped() {
        assert_eq!(
            uri(Path::new("/run/user/1000/a b%.png")),
            "file:///run/user/1000/a%20b%25.png"
        );
    }
}
