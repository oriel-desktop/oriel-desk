//! Making video of pictures on the GPU. What is asked of an encoder is
//! said here, and [`vaapi`] is the one there is: it takes the buffers the
//! compositor drew into as they are, and no picture comes to the CPU.
//! Another way of encoding on the GPU (Vulkan, NVENC) would go beside it
//! with the same [`Encoder`] to show for itself; nothing else in the
//! recording knows which it is.

pub mod vaapi;

pub use vaapi::{Encoder, codecs};

use serde::{Deserialize, Serialize};

/// What the video is made as.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Codec {
    /// H.264, which everything plays.
    #[default]
    H264,
    /// H.265, about half the size for what looks the same, which older
    /// players and some browsers do not play.
    Hevc,
}

impl Codec {
    pub const ALL: [Codec; 2] = [Codec::H264, Codec::Hevc];

    pub fn name(self) -> &'static str {
        match self {
            Codec::H264 => "h264",
            Codec::Hevc => "hevc",
        }
    }
}

/// How good the picture is kept, which is what decides how large the
/// file grows: each picture is encoded as well as this says, however
/// much that takes, so a screen that stays still costs next to nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Quality {
    Low,
    #[default]
    Medium,
    High,
}

impl Quality {
    /// The quantiser each picture is encoded with: lower is better and
    /// larger. H.265 looks as good as H.264 a few steps higher.
    pub fn quantiser(self, codec: Codec) -> i32 {
        let base = match self {
            Quality::Low => 30,
            Quality::Medium => 25,
            Quality::High => 20,
        };
        match codec {
            Codec::H264 => base,
            Codec::Hevc => base + 2,
        }
    }
}

/// The size a screen is encoded at: as it is, but even, as 4:2:0 wants.
pub fn even((width, height): (u32, u32)) -> (u32, u32) {
    (width.max(2) & !1, height.max(2) & !1)
}

/// Where a picture goes in a frame: as large as fits, in the middle. A
/// screen that changes size halfway is fitted into what the file began as.
pub(crate) fn placed(
    (width, height): (u32, u32),
    (into_w, into_h): (u32, u32),
) -> (u32, u32, u32, u32) {
    let across = u64::from(into_w) * u64::from(height);
    let down = u64::from(into_h) * u64::from(width);
    let (w, h) = match across <= down {
        true => (into_w, (across / u64::from(width.max(1))) as u32),
        false => ((down / u64::from(height.max(1))) as u32, into_h),
    };
    let (w, h) = (w.clamp(2, into_w) & !1, h.clamp(2, into_h) & !1);
    (((into_w - w) / 2) & !1, ((into_h - h) / 2) & !1, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_even() {
        assert_eq!(even((1366, 769)), (1366, 768));
        assert_eq!(even((1, 1)), (2, 2));
    }

    #[test]
    fn what_does_not_fit_gets_borders() {
        assert_eq!(placed((1920, 1080), (1920, 1080)), (0, 0, 1920, 1080));
        assert_eq!(placed((1080, 1080), (1920, 1080)), (420, 0, 1080, 1080));
        assert_eq!(placed((3840, 1080), (1920, 1080)), (0, 270, 1920, 540));
    }

    #[test]
    fn settings_are_written_as_words() {
        assert_eq!(serde_json::to_string(&Codec::Hevc).unwrap(), r#""hevc""#);
        assert_eq!(
            serde_json::from_str::<Quality>(r#""high""#).unwrap(),
            Quality::High
        );
    }
}
