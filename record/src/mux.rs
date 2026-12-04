//! The file: the video and the sound put together, as MP4 or Matroska.
//!
//! MP4 is written in fragments, each beginning at a picture a player can
//! start from, with what describes the streams at the very start. A
//! recording cut short (the service killed, the disk full) is then a file
//! that plays up to where it stopped, rather than one with nothing to
//! say what is in it.

use std::path::Path;

use ffmpeg_next as ffmpeg;
use ffmpeg_next::{Dictionary, Packet, Rational, encoder, ffi, format};
use serde::{Deserialize, Serialize};

use crate::audio;
use crate::encode::{Codec, vaapi::TICKS};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Container {
    /// What everything takes, chat programs and browsers included.
    #[default]
    Mp4,
    Mkv,
}

impl Container {
    pub fn extension(self) -> &'static str {
        match self {
            Container::Mp4 => "mp4",
            Container::Mkv => "mkv",
        }
    }

    fn format(self) -> &'static str {
        match self {
            Container::Mp4 => "mp4",
            Container::Mkv => "matroska",
        }
    }
}

/// A stream of the file, and the clock its packets came timed by.
struct Stream {
    index: usize,
    from: Rational,
    into: Rational,
}

pub struct Muxer {
    output: format::context::Output,
    container: Container,
    codec: Codec,
    video: Stream,
    audio: Option<Stream>,
    /// Whether what describes the file is written, which waits for the
    /// first packet of video.
    started: bool,
    /// Sound that came before that, written after it.
    early: Vec<Packet>,
}

/// What describes the video, cut from the front of its first packet: the
/// parameter sets the encoder put before the first picture's slices,
/// start codes and all, as FFmpeg takes them for a file's description.
/// Nothing, if the packet has no picture.
fn parameter_sets(codec: Codec, data: &[u8]) -> &[u8] {
    let picture = |header: u8| match codec {
        Codec::H264 => matches!(header & 0x1f, 1..=5),
        Codec::Hevc => (header >> 1) & 0x3f < 32,
    };
    let mut at = 0;
    while at + 3 < data.len() {
        if data[at..at + 3] != [0, 0, 1] {
            at += 1;
            continue;
        }
        if picture(data[at + 3]) {
            // A start code of four bytes begins a zero earlier.
            let end = at.saturating_sub(usize::from(at > 0 && data[at - 1] == 0));
            return &data[..end];
        }
        at += 3;
    }
    &[]
}

impl Muxer {
    /// Makes the file. What describes it is written with the first packet
    /// of video, whose parameter sets are the ones to describe it by: they
    /// are what the driver encoded with, which is not always what FFmpeg
    /// asked for (see `encode::vaapi::open`).
    pub fn new(
        path: &Path,
        container: Container,
        codec: Codec,
        video: &encoder::Video,
        sound: Option<&encoder::Audio>,
    ) -> Result<Self, String> {
        let failed = |error: ffmpeg::Error| format!("{}: {error}", path.display());
        let mut output = format::output_as(path, container.format()).map_err(failed)?;

        let mut stream = output.add_stream(video.codec()).map_err(failed)?;
        stream.set_parameters(video);
        stream.set_time_base(Rational::new(1, TICKS));
        if container == Container::Mp4 && codec == Codec::Hevc {
            // `hvc1` rather than `hev1`, or Apple's players and browsers
            // will not play it.
            // SAFETY: the stream belongs to the context, which is alive
            // and has not written anything yet.
            unsafe {
                (*(*stream.as_mut_ptr()).codecpar).codec_tag = u32::from_le_bytes(*b"hvc1");
            }
        }
        let video_index = stream.index();

        let audio_index = match sound {
            Some(sound) => {
                let mut stream = output.add_stream(sound.codec()).map_err(failed)?;
                stream.set_parameters(sound);
                stream.set_time_base(Rational::new(1, audio::RATE as i32));
                Some(stream.index())
            }
            None => None,
        };
        // Until the muxer has said which clocks it keeps, these are the
        // packets' own.
        let stream = |index: usize, from: Rational| Stream {
            index,
            from,
            into: from,
        };
        Ok(Self {
            output,
            container,
            codec,
            video: stream(video_index, Rational::new(1, TICKS)),
            audio: audio_index.map(|index| stream(index, Rational::new(1, audio::RATE as i32))),
            started: false,
            early: Vec::new(),
        })
    }

    /// Writes what describes the file, the video described by the
    /// parameter sets in `first` (by none if there is no packet).
    fn start(&mut self, first: Option<&Packet>) -> Result<(), String> {
        let sets = first
            .and_then(Packet::data)
            .map_or(&[][..], |data| parameter_sets(self.codec, data));
        // SAFETY: the stream belongs to the context, which is alive and has
        // written nothing yet. What it describes the codec by is replaced
        // with a copy FFmpeg allocated, padded as it wants, and given back
        // with the context.
        unsafe {
            let mut stream = self
                .output
                .stream_mut(self.video.index)
                .ok_or("the file lost its video")?;
            let parameters = (*stream.as_mut_ptr()).codecpar;
            ffi::av_freep((&raw mut (*parameters).extradata).cast());
            (*parameters).extradata_size = 0;
            if !sets.is_empty() {
                let padded = sets.len() + ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize;
                let copy = ffi::av_mallocz(padded).cast::<u8>();
                if copy.is_null() {
                    return Err("out of memory".to_owned());
                }
                std::ptr::copy_nonoverlapping(sets.as_ptr(), copy, sets.len());
                (*parameters).extradata = copy;
                (*parameters).extradata_size = sets.len() as i32;
            }
        }
        let mut options = Dictionary::new();
        if self.container == Container::Mp4 {
            options.set("movflags", "+frag_keyframe+empty_moov+default_base_moof");
        }
        self.output
            .write_header_with(options)
            .map_err(|error| format!("starting the file: {error}"))?;
        self.started = true;
        // The muxer may have chosen clocks of its own.
        for stream in std::iter::once(&mut self.video).chain(&mut self.audio) {
            stream.into = self
                .output
                .stream(stream.index)
                .map(|kept| kept.time_base())
                .ok_or("the file lost a stream")?;
        }
        Ok(())
    }

    fn write(
        output: &mut format::context::Output,
        stream: &Stream,
        packets: &mut Vec<Packet>,
    ) -> Result<(), String> {
        for mut packet in packets.drain(..) {
            packet.set_stream(stream.index);
            packet.rescale_ts(stream.from, stream.into);
            packet
                .write_interleaved(output)
                .map_err(|error| format!("writing: {error}"))?;
        }
        Ok(())
    }

    pub fn video(&mut self, packets: &mut Vec<Packet>) -> Result<(), String> {
        if !self.started && !packets.is_empty() {
            self.start(packets.first())?;
            let mut early = std::mem::take(&mut self.early);
            self.audio(&mut early)?;
        }
        Self::write(&mut self.output, &self.video, packets)
    }

    pub fn audio(&mut self, packets: &mut Vec<Packet>) -> Result<(), String> {
        match &self.audio {
            Some(_) if !self.started => {
                self.early.append(packets);
                Ok(())
            }
            Some(stream) => Self::write(&mut self.output, stream, packets),
            None => {
                packets.clear();
                Ok(())
            }
        }
    }

    /// Writes what ends the file.
    pub fn finish(mut self) -> Result<(), String> {
        if !self.started {
            self.start(None)?;
        }
        self.output
            .write_trailer()
            .map_err(|error| format!("finishing the file: {error}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_description_is_what_comes_before_the_picture() {
        // VPS, SPS, PPS, then an IDR slice, as H.265.
        let hevc = [
            0, 0, 0, 1, 0x40, 1, 9, 0, 0, 1, 0x42, 1, 9, 0, 0, 1, 0x44, 1, 9, 0, 0, 0, 1, 0x26, 1,
            9,
        ];
        assert_eq!(parameter_sets(Codec::Hevc, &hevc), &hevc[..19]);
        // SPS, PPS, then an IDR slice, as H.264.
        let h264 = [0, 0, 0, 1, 0x67, 9, 0, 0, 0, 1, 0x68, 9, 0, 0, 1, 0x65, 9];
        assert_eq!(parameter_sets(Codec::H264, &h264), &h264[..12]);
        // A picture alone is described by nothing.
        assert!(parameter_sets(Codec::H264, &h264[12..]).is_empty());
    }
}
