//! What a buffer says besides its picture, written into the metadata
//! PipeWire gives each ([`crate::params::buffers`] says which): when the
//! picture was shown, which parts of it changed, and where the pointer
//! is and what it looks like.
//!
//! A buffer may also carry no picture at all (its chunks empty), only to
//! say the pointer moved: that is how programs that draw the pointer
//! themselves are told of it while the screen stands still.

use pipewire::spa::sys;

use crate::params::{DAMAGE, POINTER};
use crate::pointer::Pointer;

/// How big the pointer's metadata is with a picture of that size.
pub fn pointer_size(width: u32, height: u32) -> usize {
    size_of::<sys::spa_meta_cursor>()
        + size_of::<sys::spa_meta_bitmap>()
        + (width * height * 4) as usize
}

/// What a buffer is to say.
pub struct Said<'a> {
    /// Whether the picture is in it; with no picture at all, only the
    /// pointer is told of.
    pub picture: Option<bool>,
    pub at: u64,
    pub sequence: u64,
    /// What changed, as x, y, width and height; all of it, when this is
    /// `None`.
    pub damage: Option<&'a [[i32; 4]]>,
    /// The size of the picture.
    pub size: (u32, u32),
}

/// The metadata of one kind, and how big it is, if the buffer has it.
///
/// # Safety
///
/// `buffer` is one PipeWire lent the stream.
unsafe fn find(buffer: *mut sys::spa_buffer, kind: u32, least: usize) -> Option<(*mut u8, usize)> {
    let metas = unsafe { std::slice::from_raw_parts((*buffer).metas, (*buffer).n_metas as usize) };
    let meta = metas.iter().find(|meta| meta.type_ == kind)?;
    let size = meta.size as usize;
    (size >= least && !meta.data.is_null()).then_some((meta.data.cast(), size))
}

/// Writes what a buffer is to say into it.
///
/// # Safety
///
/// `buffer` is one PipeWire lent the stream, and `lengths` how long each
/// of its parts is when a picture is in it.
pub unsafe fn write(buffer: *mut sys::spa_buffer, lengths: &[u32], said: &Said) {
    let datas =
        unsafe { std::slice::from_raw_parts_mut((*buffer).datas, (*buffer).n_datas as usize) };
    for (data, length) in datas.iter_mut().zip(lengths) {
        let chunk = unsafe { &mut *data.chunk };
        (chunk.size, chunk.flags) = match said.picture {
            Some(true) => (*length, 0),
            Some(false) => (*length, sys::SPA_CHUNK_FLAG_CORRUPTED as i32),
            None => (0, 0),
        };
    }
    if let Some((header, _)) = unsafe {
        find(
            buffer,
            sys::SPA_META_Header,
            size_of::<sys::spa_meta_header>(),
        )
    } {
        let header = unsafe { &mut *header.cast::<sys::spa_meta_header>() };
        header.flags = match said.picture {
            Some(false) => sys::SPA_META_HEADER_FLAG_CORRUPTED,
            _ => 0,
        };
        header.offset = 0;
        header.pts = said.at as i64;
        header.dts_offset = 0;
        header.seq = said.sequence;
    }
    let region = size_of::<sys::spa_meta_region>();
    if let Some((damage, size)) = unsafe { find(buffer, sys::SPA_META_VideoDamage, region) } {
        let room = (size / region).min(DAMAGE);
        let regions =
            unsafe { std::slice::from_raw_parts_mut(damage.cast::<sys::spa_meta_region>(), room) };
        let (width, height) = (said.size.0 as i32, said.size.1 as i32);
        let all = [[0, 0, width, height]];
        let parts = match (said.picture, said.damage) {
            (None, _) => &[][..],
            (Some(true), Some(parts)) => parts,
            _ => &all[..],
        };
        let bounds;
        let parts = match parts.len() <= room {
            true => parts,
            false => {
                bounds = [around(parts)];
                &bounds[..]
            }
        };
        for (region, [x, y, w, h]) in regions.iter_mut().zip(parts) {
            region.region.position = sys::spa_point { x: *x, y: *y };
            region.region.size = sys::spa_rectangle {
                width: *w as u32,
                height: *h as u32,
            };
        }
        // Fewer than there is room for end with one of nothing.
        if let Some(end) = regions.get_mut(parts.len()) {
            end.region.size = sys::spa_rectangle {
                width: 0,
                height: 0,
            };
        }
    }
}

/// The smallest part that holds all of them.
fn around(parts: &[[i32; 4]]) -> [i32; 4] {
    let left = parts.iter().map(|part| part[0]).min().unwrap_or(0);
    let top = parts.iter().map(|part| part[1]).min().unwrap_or(0);
    let right = parts
        .iter()
        .map(|part| part[0] + part[2])
        .max()
        .unwrap_or(0);
    let bottom = parts
        .iter()
        .map(|part| part[1] + part[3])
        .max()
        .unwrap_or(0);
    [left, top, right - left, bottom - top]
}

/// Writes where the pointer is into a buffer, and what it looks like
/// when the program has not had that yet: `shown` is the last picture of
/// it the program was given, and comes back as the one given now.
///
/// # Safety
///
/// `buffer` is one PipeWire lent the stream.
pub unsafe fn pointer(buffer: *mut sys::spa_buffer, pointer: &Pointer, shown: u64) -> u64 {
    let least = size_of::<sys::spa_meta_cursor>();
    let Some((meta, size)) = (unsafe { find(buffer, sys::SPA_META_Cursor, least) }) else {
        return shown;
    };
    let cursor = unsafe { &mut *meta.cast::<sys::spa_meta_cursor>() };
    // A pointer of no number is none: it is not over the screen.
    cursor.id = u32::from(pointer.over);
    cursor.flags = 0;
    cursor.position = sys::spa_point {
        x: pointer.position.0,
        y: pointer.position.1,
    };
    cursor.hotspot = sys::spa_point {
        x: pointer.hotspot.0,
        y: pointer.hotspot.1,
    };
    // No new picture, unless one is written after.
    cursor.bitmap_offset = 0;
    let Some(picture) = &pointer.picture else {
        return shown;
    };
    let fits = picture.width <= POINTER
        && picture.height <= POINTER
        && pointer_size(picture.width, picture.height) <= size;
    if !pointer.over || pointer.pictures == shown || !fits {
        return shown;
    }
    cursor.bitmap_offset = least as u32;
    let bitmap = unsafe { &mut *meta.add(least).cast::<sys::spa_meta_bitmap>() };
    bitmap.format = sys::SPA_VIDEO_FORMAT_BGRA;
    bitmap.size = sys::spa_rectangle {
        width: picture.width,
        height: picture.height,
    };
    bitmap.stride = (picture.width * 4) as i32;
    bitmap.offset = size_of::<sys::spa_meta_bitmap>() as u32;
    let pixels = unsafe { meta.add(least + size_of::<sys::spa_meta_bitmap>()) };
    unsafe { std::ptr::copy_nonoverlapping(picture.pixels.as_ptr(), pixels, picture.pixels.len()) };
    pointer.pictures
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_parts_are_told_as_one_around_them() {
        let parts = [[10, 20, 5, 5], [0, 40, 2, 2], [30, 0, 10, 1]];
        assert_eq!(around(&parts), [0, 0, 40, 42]);
    }
}
