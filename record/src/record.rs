//! One recording: a screen and its sound going into a file. The picture
//! is had on one thread and each source of sound on another; everything
//! is encoded and written on a thread of its own, which tells the
//! service how it is doing through [`Report`]s.
//!
//! Everything is timed by when it came, from when the first picture did
//! (sound heard before that is left out):
//! pictures come only when the screen changes, so the file has as many
//! as there were changes, each shown until the next.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ffmpeg_next::Packet;
use serde::Serialize;
use tokio::sync::mpsc::UnboundedSender;

use crate::audio::{self, Aac, Mixer, Sound};
use crate::capture::{Latest, wayland};
use crate::encode::vaapi::TICKS;
use crate::encode::{Codec, Encoder, Quality};
use crate::mux::{Container, Muxer};

/// How long a screen may give nothing at the very start.
const FIRST_PICTURE: Duration = Duration::from_secs(5);
/// How long the encoder waits for a picture before it looks at the sound.
const LOOK_EVERY: Duration = Duration::from_millis(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    /// Waiting for the first picture.
    Starting,
    Recording,
    /// Over, and the file is whole.
    Stopped,
    /// Over because something went wrong. What was recorded until then
    /// is kept, if anything was.
    Failed,
}

/// What it takes to start one.
#[derive(Clone, Debug)]
pub struct Plan {
    pub id: u64,
    pub output: String,
    pub path: PathBuf,
    pub codec: Codec,
    pub quality: Quality,
    pub fps: u32,
    pub cursor: bool,
    pub sound: Sound,
    pub container: Container,
}

/// What a recording tells the service.
#[derive(Debug)]
pub struct Report {
    pub id: u64,
    pub state: State,
    /// The size of the picture, once it is known.
    pub size: Option<(u32, u32)>,
    pub error: Option<String>,
}

/// What can be told to a recording under way.
pub struct Handle {
    stop: Arc<AtomicBool>,
}

impl Handle {
    /// Has it finish the file and end.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Starts a recording, which from here on says how it is doing.
pub fn start(plan: Plan, reports: UnboundedSender<Report>) -> Handle {
    let stop = Arc::new(AtomicBool::new(false));
    let handle = Handle { stop: stop.clone() };
    std::thread::spawn(move || {
        let id = plan.id;
        let end = run(&plan, &stop, &reports);
        stop.store(true, Ordering::Relaxed);
        let (state, error) = match end {
            Ok(()) => (State::Stopped, None),
            Err(error) => (State::Failed, Some(error)),
        };
        let _ = reports.send(Report {
            id,
            state,
            size: None,
            error,
        });
    });
    handle
}

/// A moment as the file counts it, from when the first picture came.
fn ticks(since: Instant, at: Instant) -> i64 {
    let micros = at.saturating_duration_since(since).as_micros() as i64;
    micros * i64::from(TICKS) / 1_000_000
}

fn run(
    plan: &Plan,
    stop: &Arc<AtomicBool>,
    reports: &UnboundedSender<Report>,
) -> Result<(), String> {
    let latest = Latest::new();
    let capture = {
        let (output, latest, stop) = (plan.output.clone(), latest.clone(), stop.clone());
        let every = Duration::from_secs(1) / plan.fps.max(1);
        let cursor = plan.cursor;
        std::thread::spawn(move || {
            let end = wayland::run(&output, every, cursor, latest, &stop);
            // Without pictures there is nothing to go on with.
            stop.store(true, Ordering::Relaxed);
            end
        })
    };
    let recorded = match plan.sound {
        Sound::None => record(plan, &latest, None, stop, reports),
        sound => match audio::start(sound, stop.clone()) {
            Ok(chunks) => record(plan, &latest, Some(chunks), stop, reports),
            Err(error) => Err(error),
        },
    };
    stop.store(true, Ordering::Relaxed);
    let captured = capture
        .join()
        .unwrap_or_else(|_| Err("capturing failed".to_owned()));
    // What ended the capture is what is worth saying.
    captured.and(recorded)
}

fn record(
    plan: &Plan,
    latest: &Latest,
    chunks: Option<std::sync::mpsc::Receiver<audio::Chunk>>,
    stop: &AtomicBool,
    reports: &UnboundedSender<Report>,
) -> Result<(), String> {
    let waiting = Instant::now();
    let first = loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if let Some(picture) = latest.take(LOOK_EVERY * 10) {
            break picture;
        }
        if waiting.elapsed() > FIRST_PICTURE {
            return Err("the screen gives no picture".to_owned());
        }
    };
    let began = first.at;
    let mut video = Encoder::new(&first, plan.codec, plan.quality, plan.fps)?;
    let mut sound = match chunks {
        Some(chunks) => {
            let mixer = Mixer::new(plan.sound.sources().len());
            Some((chunks, mixer, Aac::new()?, 0i64))
        }
        None => None,
    };
    let aac = sound.as_ref().map(|(_, _, aac, _)| aac.context());
    let mut file = Muxer::new(&plan.path, plan.container, plan.codec, video.context(), aac)?;
    let _ = reports.send(Report {
        id: plan.id,
        state: State::Recording,
        size: Some(video.size()),
        error: None,
    });

    let mut packets = Vec::new();
    let mut going = || -> Result<(), String> {
        video.encode(ticks(began, first.at), &mut packets)?;
        file.video(&mut packets)?;
        while !stop.load(Ordering::Relaxed) {
            if let Some(picture) = latest.take(LOOK_EVERY) {
                video.update(&picture)?;
                video.encode(ticks(began, picture.at), &mut packets)?;
                file.video(&mut packets)?;
            }
            if let Some((chunks, mixer, aac, next)) = &mut sound {
                // A source that ended is silent from then on.
                while let Ok(chunk) = chunks.try_recv() {
                    mixer.push(chunk);
                }
                while let Some(samples) = mixer.take(aac.length) {
                    encode_sound(began, mixer, aac, next, &samples, &mut packets)?;
                    file.audio(&mut packets)?;
                }
            }
        }
        // The last picture lasts until the end.
        video.encode(ticks(began, Instant::now()), &mut packets)?;
        video.finish(&mut packets)?;
        file.video(&mut packets)?;
        if let Some((_, mixer, aac, next)) = &mut sound {
            while let Some(samples) = mixer.rest(aac.length) {
                encode_sound(began, mixer, aac, next, &samples, &mut packets)?;
            }
            aac.finish(&mut packets)?;
            file.audio(&mut packets)?;
        }
        Ok(())
    };
    let recorded = going();
    // Whatever went wrong, what was written is made a whole file.
    let finished = file.finish();
    recorded.and(finished)
}

/// Encodes frames of the mix, at where they fall in the file. What was
/// heard before the first picture came is left out.
fn encode_sound(
    began: Instant,
    mixer: &Mixer,
    aac: &mut Aac,
    mixed: &mut i64,
    samples: &[i16],
    packets: &mut Vec<Packet>,
) -> Result<(), String> {
    let start = mixer.start().unwrap_or(began);
    let rate = f64::from(audio::RATE);
    let offset = match start >= began {
        true => (start.duration_since(began).as_secs_f64() * rate) as i64,
        false => -((began.duration_since(start).as_secs_f64() * rate) as i64),
    };
    let pts = offset + *mixed;
    *mixed += (samples.len() / 2) as i64;
    match pts >= 0 {
        true => aac.encode(samples, pts, packets),
        false => Ok(()),
    }
}
