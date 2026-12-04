//! The screens as they were when asked about. The compositor draws each
//! (`screenshot` on its socket, without the cursor) before the question
//! shows, so that the question itself is not in them: made small, for
//! the user to tell the screens a program may see apart ([`thumbs`]), or
//! whole, for the user to choose a piece of or a point on ([`screens`]).

use std::collections::HashMap;
use std::sync::Arc;

use oriel_ipc::client::Client;
use serde_json::{Value, json};

/// How wide a small picture is made, at most, in pixels: what it is
/// shown at on a screen of a scale of two.
const SMALL: u32 = 352;

/// A picture of a screen: four bytes a pixel, the last opaque.
#[derive(Clone)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}

impl Picture {
    /// The colour of a pixel, if it is there.
    pub fn at(&self, x: u32, y: u32) -> Option<[u8; 3]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let at = (y as usize * self.width as usize + x as usize) * 4;
        Some([self.rgba[at], self.rgba[at + 1], self.rgba[at + 2]])
    }
}

/// A screen and how it was drawn.
pub struct Screen {
    pub name: String,
    /// Where it is on the desktop, in logical pixels: x, y, width, height.
    pub rect: [f32; 4],
    pub focused: bool,
    pub picture: Picture,
}

/// The screens a question offers, each made small, by name. One the
/// compositor does not draw is left out: the user still sees its name.
pub fn thumbs(oriel: &mut Client, question: &Value) -> HashMap<String, Picture> {
    let mut thumbs = HashMap::new();
    let outputs = question["outputs"].as_array().into_iter().flatten();
    for name in outputs.filter_map(|output| output["name"].as_str()) {
        match drawn(oriel, name).and_then(|ppm| read(&ppm, Some(SMALL))) {
            Ok(thumb) => {
                thumbs.insert(name.to_owned(), thumb);
            }
            Err(err) => log::warn!("{name} is not drawn: {err}"),
        }
    }
    thumbs
}

/// Every screen, whole. One the compositor does not draw is left out, and
/// so is not chosen on.
pub fn screens(oriel: &mut Client) -> Result<Vec<Screen>, String> {
    let outputs = crate::call(oriel, json!({"do": "outputs"}))?;
    let mut screens = Vec::new();
    for output in outputs["outputs"].as_array().into_iter().flatten() {
        let Some(name) = output["name"].as_str() else {
            continue;
        };
        let side = |i: usize| output["rect"][i].as_f64().unwrap_or_default() as f32;
        let rect = [side(0), side(1), side(2), side(3)];
        if rect[2] <= 0.0 || rect[3] <= 0.0 {
            continue;
        }
        match drawn(oriel, name).and_then(|ppm| read(&ppm, None)) {
            Ok(picture) => screens.push(Screen {
                name: name.to_owned(),
                rect,
                focused: output["focused"] == true,
                picture,
            }),
            Err(err) => log::warn!("{name} is not drawn: {err}"),
        }
    }
    Ok(screens)
}

/// A screen as the compositor draws it, as a PPM.
fn drawn(oriel: &mut Client, output: &str) -> Result<Vec<u8>, String> {
    let file = format!("ask-{}-{output}.ppm", std::process::id());
    let ppm = crate::link::runtime(&file).ok_or("no XDG_RUNTIME_DIR")?;
    let request = json!({"do": "screenshot", "path": ppm, "output": output, "cursor": false});
    crate::call(oriel, request)?;
    let drawn = std::fs::read(&ppm);
    let _ = std::fs::remove_file(&ppm);
    drawn.map_err(|err| format!("{}: {err}", ppm.display()))
}

/// A PPM as the compositor writes one (`P6`, width and height, 255, then
/// the pixels), made at most `wide` pixels wide if told: each pixel the
/// mean of a square of them.
fn read(ppm: &[u8], wide: Option<u32>) -> Result<Picture, String> {
    let unread = || "the compositor's picture cannot be read".to_owned();
    let mut fields = ppm.splitn(5, |b| b.is_ascii_whitespace());
    let mut field = || fields.next().ok_or_else(unread);
    let (magic, w, h, max, rgb) = (field()?, field()?, field()?, field()?, field()?);
    let number = |f: &[u8]| std::str::from_utf8(f).ok()?.parse::<u32>().ok();
    let (w, h) = (number(w).ok_or_else(unread)?, number(h).ok_or_else(unread)?);
    if magic != b"P6" || max != b"255" || rgb.len() != w as usize * h as usize * 3 || w == 0 {
        return Err(unread());
    }
    let step = wide.map_or(1, |wide| w.div_ceil(wide).max(1));
    let (width, height) = ((w / step).max(1), (h / step).max(1));
    let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            let mut sum = [0u32; 3];
            for dy in 0..step {
                let row = (y * step + dy) as usize * w as usize;
                for dx in 0..step {
                    let at = (row + (x * step + dx) as usize) * 3;
                    for (c, total) in sum.iter_mut().enumerate() {
                        *total += u32::from(rgb[at + c]);
                    }
                }
            }
            let n = step * step;
            rgba.extend(sum.map(|total| (total / n) as u8));
            rgba.push(255);
        }
    }
    Ok(Picture {
        width,
        height,
        rgba: rgba.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ppm(w: u32, h: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
        let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
        for y in 0..h {
            for x in 0..w {
                out.extend(pixel(x, y));
            }
        }
        out
    }

    #[test]
    fn a_small_screen_is_kept_as_it_is() {
        let thumb = read(&ppm(2, 1, |x, _| [x as u8 * 100, 0, 7]), Some(SMALL)).unwrap();
        assert_eq!((thumb.width, thumb.height), (2, 1));
        assert_eq!(&thumb.rgba[..], [0, 0, 7, 255, 100, 0, 7, 255]);
        assert_eq!(thumb.at(1, 0), Some([100, 0, 7]));
        assert_eq!(thumb.at(2, 0), None);
    }

    #[test]
    fn a_large_one_is_made_small_by_means_of_squares() {
        // Twice as wide as kept: each pixel the mean of two by two.
        let wide = ppm(SMALL * 2, 4, |x, _| {
            [if x % 2 == 0 { 0 } else { 200 }, 10, 0]
        });
        let thumb = read(&wide, Some(SMALL)).unwrap();
        assert_eq!((thumb.width, thumb.height), (SMALL, 2));
        assert_eq!(&thumb.rgba[..4], [100, 10, 0, 255]);
        // Whole, every pixel is kept.
        let whole = read(&wide, None).unwrap();
        assert_eq!((whole.width, whole.height), (SMALL * 2, 4));
        assert_eq!(whole.at(1, 0), Some([200, 10, 0]));
    }

    #[test]
    fn what_is_not_a_picture_is_not_read() {
        assert!(read(b"P6\n2 2\n255\nabc", None).is_err());
        assert!(read(b"P3\n1 1\n255\nabc", None).is_err());
        assert!(read(b"P6\n1", None).is_err());
    }
}
