//! Screenshots: the screen that has the focus, as it is now and without
//! the pointer, all of it (Print Screen) or an area of it the user drags
//! out (`area`: Super+Shift+S, or the button at the foot of the quick
//! settings), kept as a PNG among the user's pictures (`Screenshots` in
//! `XDG_PICTURES_DIR`) and put on the clipboard, with a notification that
//! shows it and has two buttons: one shows the file in its folder, the
//! other opens it, as clicking the notification itself does.
//!
//! The compositor draws the screen (`screenshot` on its own socket, into
//! a PPM file beside the socket), asked over a connection of its own off
//! the UI thread, where the picture is cut and made a PNG too. An area is
//! cut from the picture taken when the choosing began, which is what the
//! user chooses on, so nothing the desk shows meanwhile is in it. The
//! clipboard is `crate::clipboard`'s, since a shortcut is not a press in
//! one of the program's surfaces, which `wl_data_device` would want.

mod area;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use oriel_ipc::client::Client;
use oriel_ui::{background, sleep, spawn_local};
use serde_json::{Value, json};

use crate::lang::tr;

/// How long the compositor is given to draw the screen.
const WAIT: Duration = Duration::from_secs(5);

/// How long the quick settings take to go once closed: the compositor's
/// usual 240 ms, and a little more.
const CLOSING: Duration = Duration::from_millis(400);

/// A screen as the compositor drew it.
pub struct Shot {
    /// Its name.
    output: String,
    /// Its size in logical pixels, which the area is chosen in.
    logical: (f32, f32),
    width: u32,
    height: u32,
    /// Four bytes a pixel, the last always opaque, as oriel-ui shows them.
    rgba: Arc<[u8]>,
}

/// Takes all of the focused screen, keeps it and copies it.
pub fn take() {
    background(|| capture().and_then(|shot| keep(&shot, None)), done);
}

/// Has the user choose an area of the focused screen, once what was just
/// closed (the quick settings, whose button asked for it) has gone from
/// the screen.
pub fn choose_after_close() {
    spawn_local(async {
        sleep(CLOSING).await;
        choose();
    })
    .detach();
}

/// Has the user choose an area of the focused screen, then keeps and
/// copies that.
pub fn choose() {
    if area::choosing() {
        return;
    }
    background(capture, |shot| match shot {
        Ok(shot) => area::open(Arc::new(shot)),
        Err(e) => log::warn!("a screenshot: {e}"),
    });
}

/// The keys of the notification's buttons, each followed by the path of
/// the file it is of, so that nothing has to be kept to know which.
const SHOW: &str = "screenshot-show:";
const VIEW: &str = "screenshot-view:";

/// What was kept is copied and told of.
fn done(kept: Result<(PathBuf, Arc<Vec<u8>>), String>) {
    match kept {
        Ok((path, png)) => {
            copy(png, &path);
            let file = path.to_string_lossy();
            crate::notify::notify(json!({
                "app": tr!("Screenshot"),
                "icon": file,
                "summary": tr!("Screenshot taken"),
                "body": tr!("Copied to the clipboard, and kept in your pictures."),
                "actions": [
                    {"id": "default", "text": tr!("View")},
                    {"id": format!("{SHOW}{file}"), "text": tr!("Show in Folder")},
                    {"id": format!("{VIEW}{file}"), "text": tr!("View")},
                ],
            }));
        }
        Err(e) => log::warn!("a screenshot: {e}"),
    }
}

/// A button of a screenshot's notification was pressed: whether it was
/// one of those.
pub fn invoked(action: &str) -> bool {
    if let Some(file) = action.strip_prefix(VIEW) {
        crate::apps::open(file);
    } else if let Some(file) = action.strip_prefix(SHOW) {
        show_in_folder(PathBuf::from(file));
    } else {
        return false;
    }
    true
}

/// A notification itself was clicked: if it is a screenshot's, the
/// picture is opened. `default` is the same key in every notification,
/// so which picture is told by its View button, the notification being
/// still there when it is told of.
pub fn clicked(id: u32) {
    let file = crate::notify::all().with_untracked(|all| {
        let notice = all.iter().find(|n| n.id == id)?;
        notice
            .actions
            .iter()
            .find_map(|(key, _)| key.strip_prefix(VIEW).map(str::to_owned))
    });
    if let Some(file) = file {
        crate::apps::open(&file);
    }
}

/// Has the file manager show the folder a file is in with the file chosen
/// there (`org.freedesktop.FileManager1`, which Nautilus answers), or, if
/// none answers, opens the folder.
fn show_in_folder(file: PathBuf) {
    std::thread::spawn(move || {
        let uri = oriel_ui::uri_list(&[&file]);
        let uri = String::from_utf8_lossy(&uri).trim_end().to_owned();
        let shown = zbus::blocking::Connection::session().and_then(|bus| {
            bus.call_method(
                Some("org.freedesktop.FileManager1"),
                "/org/freedesktop/FileManager1",
                Some("org.freedesktop.FileManager1"),
                "ShowItems",
                &(vec![uri], ""),
            )
        });
        if let Err(e) = shown {
            log::warn!("showing {} in its folder: {e}", file.display());
            if let Some(dir) = file.parent() {
                crate::apps::open(&dir.to_string_lossy());
            }
        }
    });
}

/// Has the compositor draw the focused screen.
fn capture() -> Result<Shot, String> {
    let socket = crate::compositor::socket().ok_or("no compositor socket")?;
    let mut oriel = Client::connect(&socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    let mut ask = |request: Value| match oriel.call(request, WAIT) {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(refused)) => Err(refused.message),
        Err(e) => Err(e.to_string()),
    };
    let outputs = ask(json!({"do": "outputs"}))?;
    let focused = outputs["outputs"]
        .as_array()
        .and_then(|all| all.iter().find(|o| o["focused"] == true))
        .ok_or("no screen has the focus")?;
    let output = focused["name"].as_str().unwrap_or_default().to_owned();
    let side = |i: usize| focused["rect"][i].as_f64().unwrap_or(0.0) as f32;
    let logical = (side(2), side(3));
    let ppm = crate::link::runtime(&format!("desk-screenshot-{}.ppm", std::process::id()))
        .ok_or("no XDG_RUNTIME_DIR")?;
    ask(json!({
        "do": "screenshot",
        "path": ppm,
        "output": output,
        "cursor": false,
    }))?;
    let drawn = std::fs::read(&ppm);
    let _ = std::fs::remove_file(&ppm);
    let drawn = drawn.map_err(|e| format!("{}: {e}", ppm.display()))?;
    let (width, height, rgba) = pixels(&drawn).ok_or("the compositor's picture cannot be read")?;
    Ok(Shot {
        output,
        logical,
        width,
        height,
        rgba: rgba.into(),
    })
}

/// Keeps all of a screen, or the area `[x, y, width, height]` of it in its
/// pixels, as a PNG: where, and the PNG.
fn keep(shot: &Shot, area: Option<[u32; 4]>) -> Result<(PathBuf, Arc<Vec<u8>>), String> {
    let png = png(shot, area).ok_or("the picture cannot be made a PNG")?;
    let dir = pictures().join("Screenshots");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(name());
    std::fs::write(&path, &png).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((path, Arc::new(png)))
}

/// A PPM as the compositor writes one (`P6`, width and height, 255, then
/// the pixels): its size, and its pixels with an opaque alpha added.
fn pixels(ppm: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut fields = ppm.splitn(5, |b| b.is_ascii_whitespace());
    let (magic, w, h, max, rgb) = (
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
    );
    let number = |f: &[u8]| std::str::from_utf8(f).ok()?.parse::<u32>().ok();
    let (w, h) = (number(w)?, number(h)?);
    if magic != b"P6" || max != b"255" || rgb.len() != w as usize * h as usize * 3 {
        return None;
    }
    let rgba = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|&[r, g, b]| [r, g, b, 255])
        .collect();
    Some((w, h, rgba))
}

/// All of a screen, or an area of it, as a PNG of its colors.
fn png(shot: &Shot, area: Option<[u32; 4]>) -> Option<Vec<u8>> {
    let [x, y, w, h] = area.unwrap_or([0, 0, shot.width, shot.height]);
    if w == 0 || h == 0 || x + w > shot.width || y + h > shot.height {
        return None;
    }
    let row = shot.width as usize * 4;
    let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
    for line in y..y + h {
        let start = line as usize * row + x as usize * 4;
        let pixels = &shot.rgba[start..start + w as usize * 4];
        rgb.extend(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|&[r, g, b, _]| [r, g, b]),
        );
    }
    let picture = image::RgbImage::from_raw(w, h, rgb)?;
    let mut out = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// `XDG_PICTURES_DIR` as `user-dirs.dirs` says it, or `~/Pictures`.
fn pictures() -> PathBuf {
    crate::files::user_dir("XDG_PICTURES_DIR", "Pictures")
}

/// `Screenshot 2026-11-18 14-03-27.png`, by the local time.
fn name() -> String {
    // SAFETY: `time` with no out pointer, and `localtime_r` into a `tm`
    // of our own.
    let tm = unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm
    };
    format!(
        "Screenshot {}-{:02}-{:02} {:02}-{:02}-{:02}.png",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

/// Puts a screenshot on the clipboard, in place of what was there: the
/// PNG itself, and the file it was kept in, as a `file://` address for
/// file managers and as its path for whatever takes only text.
fn copy(png: Arc<Vec<u8>>, path: &Path) {
    let file = path.to_string_lossy().into_owned();
    crate::clipboard::copy(vec![
        ("image/png".into(), png),
        (
            "text/uri-list".into(),
            Arc::new(oriel_ui::uri_list(&[path])),
        ),
        (
            "text/plain;charset=utf-8".into(),
            Arc::new(file.into_bytes()),
        ),
    ]);
}

#[cfg(test)]
mod tests {
    #[test]
    fn ppm_to_png() {
        let mut ppm = b"P6\n2 1\n255\n".to_vec();
        ppm.extend([255, 0, 0, 0, 0, 255]);
        let (width, height, rgba) = super::pixels(&ppm).unwrap();
        assert_eq!(rgba, [255, 0, 0, 255, 0, 0, 255, 255]);
        assert!(super::pixels(b"P6\n2 1\n255\n\0").is_none());
        let shot = super::Shot {
            output: String::new(),
            logical: (2.0, 1.0),
            width,
            height,
            rgba: rgba.into(),
        };
        let all = image::load_from_memory(&super::png(&shot, None).unwrap()).unwrap();
        assert_eq!(all.to_rgb8().into_raw(), [255, 0, 0, 0, 0, 255]);
        let right = super::png(&shot, Some([1, 0, 1, 1])).unwrap();
        let right = image::load_from_memory(&right).unwrap().to_rgb8();
        assert_eq!(
            (right.dimensions(), right.into_raw()),
            ((1, 1), vec![0, 0, 255])
        );
        assert!(super::png(&shot, Some([1, 0, 2, 1])).is_none());
    }
}
