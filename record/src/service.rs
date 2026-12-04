//! The service itself: one task that holds everything that is known and
//! changes it, one thing at a time, as requests and reports come in. A
//! recording runs beside it and sends it messages.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use crate::capture::wayland;
use crate::encode::{self, Codec};
use crate::inhibit::{self, Inhibition};
use crate::ipc::{self, Asked, BACKLOG, Refusal, Request};
use crate::record::{self, Handle, Plan, Report, State};
use crate::settings::Settings;

/// Where a service keeps what it needs.
pub struct Paths {
    pub socket: PathBuf,
    pub settings: PathBuf,
}

/// What the service tells of a recording.
#[derive(Clone, Debug, Serialize)]
pub struct Recording {
    pub id: u64,
    pub output: String,
    pub path: PathBuf,
    pub codec: Codec,
    pub state: State,
    pub size: Option<(u32, u32)>,
    /// When it began, in milliseconds since 1970, for a clock to be shown.
    pub since: u64,
    pub error: Option<String>,
}

/// The one under way, and what goes with it.
struct Running {
    recording: Recording,
    handle: Handle,
    _awake: Option<Inhibition>,
}

/// What the GPU was found to encode in: not yet known, the codecs, or
/// why there are none.
type Found = Option<Result<Vec<Codec>, String>>;

struct Service {
    paths: Paths,
    settings: Settings,
    codecs: Found,
    running: Option<Running>,
    next: u64,
    subscribers: Vec<mpsc::Sender<String>>,
    reports: mpsc::UnboundedSender<Report>,
}

/// An event as a line.
fn event(name: &str, body: &impl Serialize) -> String {
    let mut value = serde_json::to_value(body).expect("what is told is plain data");
    if let Value::Object(object) = &mut value {
        object.insert("event".to_owned(), name.into());
    }
    value.to_string()
}

/// Runs the service until told to stop.
pub async fn run(paths: Paths) -> std::io::Result<()> {
    let listener = ipc::listen(&paths.socket).await?;
    let (asked, mut requests) = mpsc::unbounded_channel();
    tokio::spawn(ipc::serve(listener, asked));

    // Trying out the GPU takes a moment, which the socket need not wait for.
    let (found, mut probed) = oneshot::channel();
    tokio::task::spawn_blocking(move || found.send(encode::codecs()));

    let (reports, mut reported) = mpsc::unbounded_channel();
    let mut service = Service {
        settings: Settings::load(&paths.settings),
        paths,
        codecs: None,
        running: None,
        next: 1,
        subscribers: Vec::new(),
        reports,
    };

    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    loop {
        tokio::select! {
            Some(asked) = requests.recv() => service.answer(asked).await,
            Some(report) = reported.recv() => service.reported(report),
            Ok(found) = &mut probed, if service.codecs.is_none() => {
                if let Err(error) = &found {
                    eprintln!("oriel-record: {error}");
                }
                service.codecs = Some(found);
                service.tell_status();
            }
            _ = tokio::signal::ctrl_c() => break,
            _ = terminate.recv() => break,
        }
    }

    // A recording under way is finished, so that its file is whole.
    if let Some(running) = &service.running {
        running.handle.stop();
        while let Some(report) = reported.recv().await {
            if matches!(report.state, State::Stopped | State::Failed) {
                break;
            }
        }
    }
    let _ = std::fs::remove_file(&service.paths.socket);
    Ok(())
}

/// The local time, as a name of a file may have it.
fn now_for_a_name() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs()) as libc::time_t;
    // SAFETY: both are ours and alive through the call, which fills in
    // the second from the first.
    let local = unsafe {
        let mut local: libc::tm = std::mem::zeroed();
        libc::localtime_r(&seconds, &mut local);
        local
    };
    format!(
        "{:04}-{:02}-{:02} {:02}-{:02}-{:02}",
        local.tm_year + 1900,
        local.tm_mon + 1,
        local.tm_mday,
        local.tm_hour,
        local.tm_min,
        local.tm_sec
    )
}

/// A path in `folder` for `name`, with a number added if one is there.
fn free_path(folder: &Path, name: &str, extension: &str) -> PathBuf {
    let mut path = folder.join(format!("{name}.{extension}"));
    let mut number = 2;
    while path.exists() {
        path = folder.join(format!("{name} ({number}).{extension}"));
        number += 1;
    }
    path
}

impl Service {
    fn status(&self) -> Value {
        let (codecs, problem) = match &self.codecs {
            None => (None, None),
            Some(Ok(codecs)) => (Some(codecs.clone()), None),
            Some(Err(error)) => (Some(Vec::new()), Some(error.clone())),
        };
        json!({
            "codecs": codecs,
            "problem": problem,
            "codec": self.settings.codec,
            "quality": self.settings.quality,
            "fps": self.settings.fps,
            "sound": self.settings.sound,
            "cursor": self.settings.cursor,
            "container": self.settings.container,
            "folder": self.settings.folder(),
        })
    }

    fn tell(&mut self, line: String) {
        // Someone too far behind is told no more, and can come back.
        self.subscribers
            .retain(|subscriber| subscriber.try_send(line.clone()).is_ok());
    }

    fn tell_status(&mut self) {
        let line = event("status", &self.status());
        self.tell(line);
    }

    fn reported(&mut self, report: Report) {
        let Some(running) = &mut self.running else {
            return;
        };
        if running.recording.id != report.id {
            return;
        }
        let recording = &mut running.recording;
        let started = recording.state == State::Recording;
        recording.state = report.state;
        recording.size = report.size.or(recording.size);
        recording.error = report.error;
        let line = event("recording", &*recording);
        if matches!(report.state, State::Stopped | State::Failed) {
            // A file nothing was written into is no use to anyone.
            if !started {
                let _ = std::fs::remove_file(&recording.path);
            }
            self.running = None;
        }
        self.tell(line);
    }

    async fn start(&mut self, output: String, name: Option<String>) -> Result<Value, Refusal> {
        if self.running.is_some() {
            return Err(Refusal::bad_request("a recording is under way"));
        }
        let codecs = match &self.codecs {
            None => return Err(Refusal::failed("the GPU is still being tried out")),
            Some(Err(error)) => return Err(Refusal::failed(error.clone())),
            Some(Ok(codecs)) => codecs,
        };
        let settings = &self.settings;
        if !codecs.contains(&settings.codec) {
            let name = settings.codec.name();
            return Err(Refusal::failed(format!("the GPU cannot encode {name}")));
        }
        let name = name.unwrap_or_else(|| format!("Screen recording {}", now_for_a_name()));
        if name.is_empty() || name.contains('/') || name.starts_with('.') {
            return Err(Refusal::bad_request("a name is not a path"));
        }
        let folder = settings.folder();
        std::fs::create_dir_all(&folder)
            .map_err(|error| Refusal::failed(format!("{}: {error}", folder.display())))?;
        let path = free_path(&folder, &name, settings.container.extension());

        let id = self.next;
        self.next += 1;
        let plan = Plan {
            id,
            output: output.clone(),
            path: path.clone(),
            codec: settings.codec,
            quality: settings.quality,
            fps: settings.fps,
            cursor: settings.cursor,
            sound: settings.sound,
            container: settings.container,
        };
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u64);
        let recording = Recording {
            id,
            output,
            path,
            codec: plan.codec,
            state: State::Starting,
            size: None,
            since,
            error: None,
        };
        let handle = record::start(plan, self.reports.clone());
        let line = event("recording", &recording);
        self.running = Some(Running {
            recording,
            handle,
            _awake: inhibit::hold("Recording the screen").await,
        });
        self.tell(line);
        Ok(json!(id))
    }

    async fn answer(&mut self, asked: Asked) {
        let Asked {
            request,
            answer,
            events,
        } = asked;
        let result = match request {
            Request::Hello {} => Ok(json!({
                "service": "oriel-record",
                "protocol": 1,
                "version": env!("CARGO_PKG_VERSION"),
            })),
            Request::Subscribe {} => {
                // There is room: nothing was sent on a new subscriber.
                let mut lines = vec![event("status", &self.status())];
                if let Some(running) = &self.running {
                    lines.push(event("recording", &running.recording));
                }
                if lines.len() < BACKLOG {
                    for line in lines {
                        let _ = events.try_send(line);
                    }
                }
                self.subscribers.push(events);
                Ok(Value::Null)
            }
            Request::Status {} => Ok(self.status()),
            Request::Set {
                codec,
                quality,
                fps,
                sound,
                cursor,
                container,
                folder,
            } => {
                let settings = &mut self.settings;
                settings.codec = codec.unwrap_or(settings.codec);
                settings.quality = quality.unwrap_or(settings.quality);
                settings.fps = fps.unwrap_or(settings.fps).clamp(1, 120);
                settings.sound = sound.unwrap_or(settings.sound);
                settings.cursor = cursor.unwrap_or(settings.cursor);
                settings.container = container.unwrap_or(settings.container);
                settings.folder = folder.unwrap_or(std::mem::take(&mut settings.folder));
                if let Err(error) = self.settings.save(&self.paths.settings) {
                    eprintln!("oriel-record: keeping settings: {error}");
                }
                self.tell_status();
                Ok(self.status())
            }
            Request::Outputs {} => {
                // It asks the compositor, which must not hold up the rest.
                tokio::spawn(async move {
                    let outputs = tokio::task::spawn_blocking(wayland::outputs).await;
                    let outputs = outputs.unwrap_or_else(|error| Err(error.to_string()));
                    let _ = answer.send(match outputs {
                        Ok(outputs) => Ok(json!(outputs)),
                        Err(error) => Err(Refusal::failed(error)),
                    });
                });
                return;
            }
            Request::Start { output, name } => self.start(output, name).await,
            Request::Stop {} => match &self.running {
                Some(running) => {
                    running.handle.stop();
                    Ok(Value::Null)
                }
                None => Err(Refusal::not_found("nothing is being recorded")),
            },
        };
        let _ = answer.send(result);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_taken_gets_a_number() {
        let folder = std::env::temp_dir().join(format!("oriel-record-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(free_path(&folder, "a", "mp4"), folder.join("a.mp4"));
        std::fs::write(folder.join("a.mp4"), "").unwrap();
        assert_eq!(free_path(&folder, "a", "mp4"), folder.join("a (2).mp4"));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn the_time_is_written_as_names_have_it() {
        let name = now_for_a_name();
        assert_eq!(name.len(), "2026-01-01 00-00-00".len());
        assert!(!name.contains(':'));
    }
}
