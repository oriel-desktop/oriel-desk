//! The sound: what the machine plays, the microphone, or both mixed into
//! one, read through FFmpeg's `pulse` input (PipeWire answers for
//! PulseAudio) and made into AAC.
//!
//! Each source is read on a thread of its own and sent on as it comes,
//! with when it came. The rest is done where the file is written: the
//! sources are lined up by when each began and added together
//! ([`Mixer`]), and encoded ([`Aac`]).

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ffmpeg_next as ffmpeg;
use ffmpeg_next::format::{Sample, sample};
use ffmpeg_next::{ChannelLayout, Dictionary, Packet, Rational, codec, encoder, format, frame};
use serde::{Deserialize, Serialize};

/// Samples a second, of each channel.
pub const RATE: u32 = 48_000;
/// Two channels, 16 bits each, as the sources are read.
const CHANNELS: usize = 2;
/// Frames of samples each read of a source brings, about 20 ms.
const READ: usize = 1024;
/// How far one source may run ahead of another that has nothing yet
/// before that one is taken to be silent.
const LAG: usize = RATE as usize / 2;

/// What sound goes into a recording.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Sound {
    None,
    /// What the machine plays.
    #[default]
    System,
    Microphone,
    Both,
}

impl Sound {
    /// What `pulse` is to read, by name.
    pub fn sources(self) -> &'static [&'static str] {
        const SYSTEM: &str = "@DEFAULT_MONITOR@";
        const MICROPHONE: &str = "@DEFAULT_SOURCE@";
        match self {
            Sound::None => &[],
            Sound::System => &[SYSTEM],
            Sound::Microphone => &[MICROPHONE],
            Sound::Both => &[SYSTEM, MICROPHONE],
        }
    }
}

/// Some of what one source said: frames of two samples each.
pub struct Chunk {
    pub source: usize,
    /// When it was read, which is about when its last sample was heard.
    pub at: Instant,
    pub samples: Vec<i16>,
}

fn open(name: &str) -> Result<format::context::Input, String> {
    let input = ffmpeg::device::input::audio()
        .find(|format| format.name() == "pulse")
        .ok_or("FFmpeg cannot read from PulseAudio")?;
    let mut options = Dictionary::new();
    options.set("sample_rate", &RATE.to_string());
    options.set("channels", &CHANNELS.to_string());
    options.set("fragment_size", &(READ * CHANNELS * 2).to_string());
    options.set("name", "oriel-record");
    options.set("stream_name", "Screen recording");
    let context = format::open_with(&name, &input, options)
        .map_err(|error| format!("reading sound from {name}: {error}"))?;
    Ok(context.input())
}

/// Starts reading each source until `stop`, or until nobody listens.
/// It fails at once, on this thread, when one cannot be had.
pub fn start(sound: Sound, stop: Arc<AtomicBool>) -> Result<mpsc::Receiver<Chunk>, String> {
    ffmpeg::init().map_err(|error| error.to_string())?;
    ffmpeg::device::register_all();
    let inputs = sound
        .sources()
        .iter()
        .map(|name| open(name))
        .collect::<Result<Vec<_>, _>>()?;
    let (chunks, received) = mpsc::channel();
    for (source, mut input) in inputs.into_iter().enumerate() {
        let (chunks, stop) = (chunks.clone(), stop.clone());
        std::thread::spawn(move || {
            for (_, packet) in input.packets() {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let bytes = packet.data().unwrap_or_default();
                let samples = bytes
                    .chunks_exact(2)
                    .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
                    .collect();
                let chunk = Chunk {
                    source,
                    at: Instant::now(),
                    samples,
                };
                if chunks.send(chunk).is_err() {
                    return;
                }
            }
        });
    }
    Ok(received)
}

/// One source's samples that are not mixed yet.
#[derive(Default)]
struct Lane {
    /// Where its first waiting frame goes, counted in frames from the
    /// start of the mix; `None` until it has said anything.
    at: Option<u64>,
    waiting: VecDeque<i16>,
}

impl Lane {
    /// Where what it has runs out.
    fn end(&self) -> u64 {
        self.at
            .map_or(0, |at| at + (self.waiting.len() / CHANNELS) as u64)
    }
}

/// Lines the sources up by when each began, and adds them together.
pub struct Mixer {
    lanes: Vec<Lane>,
    /// When the first sample of the mix was heard.
    start: Option<Instant>,
    /// Frames handed out so far.
    mixed: u64,
}

fn frames(duration: Duration) -> u64 {
    (duration.as_secs_f64() * f64::from(RATE)).round() as u64
}

impl Mixer {
    pub fn new(sources: usize) -> Self {
        Self {
            lanes: (0..sources).map(|_| Lane::default()).collect(),
            start: None,
            mixed: 0,
        }
    }

    /// When the first sample of the mix was heard, once one was.
    pub fn start(&self) -> Option<Instant> {
        self.start
    }

    pub fn push(&mut self, chunk: Chunk) {
        let length = (chunk.samples.len() / CHANNELS) as u32;
        let began = chunk
            .at
            .checked_sub(Duration::from_secs(1) * length / RATE)
            .unwrap_or(chunk.at);
        let start = *self.start.get_or_insert(began);
        let mixed = self.mixed;
        let Some(lane) = self.lanes.get_mut(chunk.source) else {
            return;
        };
        // A source that begins later begins later in the mix too.
        let at = lane
            .at
            .get_or_insert_with(|| frames(began.saturating_duration_since(start)).max(mixed));
        // What comes after the mix went past it is too late to be heard.
        if lane.waiting.is_empty() && *at < mixed {
            *at = mixed;
        }
        lane.waiting.extend(chunk.samples);
    }

    /// The next `length` frames, once every source has said them, or one
    /// is so far ahead that the others are taken to be silent.
    pub fn take(&mut self, length: usize) -> Option<Vec<i16>> {
        let end = self.mixed + length as u64;
        let every = self.lanes.iter().all(|lane| lane.end() >= end);
        let ahead = self.lanes.iter().any(|lane| lane.end() >= end + LAG as u64);
        if !every && !ahead {
            return None;
        }
        let mut sum = vec![0i32; length * CHANNELS];
        for lane in &mut self.lanes {
            let Some(at) = lane.at else {
                continue;
            };
            let first = at.max(self.mixed);
            let last = lane.end().min(end);
            for frame in first..last {
                let from = (frame - at) as usize * CHANNELS;
                let to = (frame - self.mixed) as usize * CHANNELS;
                for channel in 0..CHANNELS {
                    sum[to + channel] += i32::from(lane.waiting[from + channel]);
                }
            }
            let used = end
                .saturating_sub(at)
                .min((lane.waiting.len() / CHANNELS) as u64);
            lane.waiting.drain(..used as usize * CHANNELS);
            lane.at = Some(match lane.waiting.is_empty() {
                true => (at + used).max(end),
                false => at + used,
            });
        }
        self.mixed = end;
        Some(
            sum.into_iter()
                .map(|value| value.clamp(i16::MIN.into(), i16::MAX.into()) as i16)
                .collect(),
        )
    }

    /// What is left at the end, whatever has not come yet taken to be
    /// silent: at most `length` frames.
    pub fn rest(&mut self, length: usize) -> Option<Vec<i16>> {
        let most = self.lanes.iter().map(Lane::end).max().unwrap_or(0);
        let left = most.saturating_sub(self.mixed).min(length as u64) as usize;
        if left == 0 {
            return None;
        }
        let end = self.mixed + left as u64;
        for lane in &mut self.lanes {
            lane.at.get_or_insert(self.mixed);
            let short = end.saturating_sub(lane.end()) as usize;
            lane.waiting
                .extend(std::iter::repeat_n(0, short * CHANNELS));
        }
        self.take(left)
    }
}

/// The AAC encoder: FFmpeg's own, two channels at [`RATE`].
pub struct Aac {
    encoder: encoder::Audio,
    /// Frames of samples it takes at a time.
    pub length: usize,
}

const PLANAR: Sample = Sample::F32(sample::Type::Planar);

impl Aac {
    pub fn new() -> Result<Self, String> {
        let failed = |error: ffmpeg::Error| format!("the AAC encoder: {error}");
        let found = encoder::find_by_name("aac").ok_or("FFmpeg has no AAC encoder")?;
        let context = codec::Context::new_with_codec(found);
        let mut audio = context.encoder().audio().map_err(failed)?;
        audio.set_rate(RATE as i32);
        audio.set_channel_layout(ChannelLayout::STEREO);
        audio.set_format(PLANAR);
        audio.set_bit_rate(192_000);
        audio.set_time_base(Rational::new(1, RATE as i32));
        audio.set_flags(codec::Flags::GLOBAL_HEADER);
        let encoder = audio.open_as(found).map_err(failed)?;
        let length = match encoder.frame_size() {
            0 => READ,
            length => length as usize,
        };
        Ok(Self { encoder, length })
    }

    /// What is encoded, for the file to describe it.
    pub fn context(&self) -> &encoder::Audio {
        &self.encoder
    }

    /// Encodes frames of samples that begin at `pts`, counted in samples.
    pub fn encode(
        &mut self,
        samples: &[i16],
        pts: i64,
        out: &mut Vec<Packet>,
    ) -> Result<(), String> {
        let length = samples.len() / CHANNELS;
        let mut raw = frame::Audio::new(PLANAR, length, ChannelLayout::STEREO);
        raw.set_rate(RATE);
        raw.set_pts(Some(pts));
        for channel in 0..CHANNELS {
            let plane = raw.plane_mut::<f32>(channel);
            for (into, frame) in plane.iter_mut().zip(samples.chunks_exact(CHANNELS)) {
                *into = f32::from(frame[channel]) / 32768.0;
            }
        }
        self.encoder
            .send_frame(&raw)
            .map_err(|error| format!("encoding sound: {error}"))?;
        self.drain(out)
    }

    pub fn finish(&mut self, out: &mut Vec<Packet>) -> Result<(), String> {
        self.encoder
            .send_eof()
            .map_err(|error| format!("encoding sound: {error}"))?;
        self.drain(out)
    }

    fn drain(&mut self, out: &mut Vec<Packet>) -> Result<(), String> {
        loop {
            let mut packet = Packet::empty();
            match self.encoder.receive_packet(&mut packet) {
                Ok(()) => out.push(packet),
                Err(ffmpeg::Error::Other {
                    errno: ffmpeg::error::EAGAIN,
                })
                | Err(ffmpeg::Error::Eof) => return Ok(()),
                Err(error) => return Err(format!("encoding sound: {error}")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(source: usize, at: Instant, value: i16, length: usize) -> Chunk {
        Chunk {
            source,
            at,
            samples: vec![value; length * CHANNELS],
        }
    }

    #[test]
    fn one_source_comes_out_as_it_went_in() {
        let now = Instant::now();
        let mut mixer = Mixer::new(1);
        mixer.push(chunk(0, now, 7, 1500));
        assert_eq!(mixer.take(1024), Some(vec![7; 2048]));
        assert_eq!(mixer.take(1024), None);
    }

    #[test]
    fn two_sources_are_added_together_and_kept_in_range() {
        let now = Instant::now();
        let mut mixer = Mixer::new(2);
        mixer.push(chunk(0, now, 30_000, 1024));
        assert_eq!(mixer.take(1024), None, "the other has said nothing yet");
        mixer.push(chunk(1, now, 30_000, 1024));
        assert_eq!(mixer.take(1024), Some(vec![i16::MAX; 2048]));
    }

    #[test]
    fn a_silent_source_does_not_hold_the_other_up_for_ever() {
        let now = Instant::now();
        let mut mixer = Mixer::new(2);
        mixer.push(chunk(0, now, 5, LAG + 2048));
        assert_eq!(mixer.take(1024), Some(vec![5; 2048]));
    }

    #[test]
    fn a_source_that_begins_later_begins_later_in_the_mix() {
        let now = Instant::now();
        let mut mixer = Mixer::new(2);
        let half = Duration::from_millis(500);
        // The first began 1 s ago, the second half a second ago.
        mixer.push(chunk(0, now + half, 1, RATE as usize));
        mixer.push(chunk(1, now + half, 2, RATE as usize / 2));
        let mixed = mixer.take(RATE as usize).unwrap();
        assert_eq!(mixed[0], 1);
        assert_eq!(mixed[RATE as usize - 2], 1);
        assert_eq!(mixed[RATE as usize + 2], 3);
    }

    #[test]
    fn what_is_left_comes_out_at_the_end() {
        let now = Instant::now();
        let mut mixer = Mixer::new(2);
        mixer.push(chunk(0, now, 4, 300));
        assert_eq!(mixer.take(1024), None);
        assert_eq!(mixer.rest(1024), Some(vec![4; 600]));
        assert_eq!(mixer.rest(1024), None);
    }
}
