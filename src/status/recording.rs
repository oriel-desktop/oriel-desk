//! The page of the quick settings for recording a screen, which
//! oriel-record does: while nothing is recorded, what would be — the
//! screen, the sound, the video — a row each saying only how it is now,
//! which unfolds, one at a time, to change it; while a recording is about
//! to begin (`countdown`), in how many seconds, with the way to call it
//! off; and while there is one, for how long, with the way to stop it. The page is as tall however
//! much is unfolded, which scrolls where there is no room for it: a panel
//! that grew would be made again at each step of growing. What is set is
//! kept by oriel-record and shown as it says it is.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oriel_ui::*;
use oriel_ui_lucide::{
    CHEVRON_DOWN, CHEVRON_UP, CIRCLE_DOT, FOLDER_OPEN, Icon, MIC, MONITOR, VIDEO, VOLUME_2,
    VOLUME_X, icon,
};
use oriel_ui_widgets::{button, switch};
use serde_json::{Value, json};

use super::countdown;
use super::pages::{dim, keep_a_screen, screen_list};
use super::panel::{Page, choice, heading, line};
use super::services::{self, Service, over};
use crate::lang::{Msg, msg, tr};
use crate::look::look;
use crate::machine::chooser;

/// How far the panel's edge is from what it shows, where the bar of what
/// scrolls goes.
const EDGE: f32 = 12.0;

/// How a part unfolds and folds.
const UNFOLD: Curve = Curve::ms(200);

/// What the page shows.
#[derive(Clone, Copy, PartialEq)]
enum Shown {
    Idle,
    Counting,
    Busy,
}

/// What can be unfolded.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Screen,
    Sound,
    Video,
}

/// What can be recorded with, as oriel-record calls it.
const SOUNDS: [(&str, Icon, Msg); 4] = [
    ("none", VOLUME_X, msg!("No sound")),
    ("system", VOLUME_2, msg!("Sound from the computer")),
    ("microphone", MIC, msg!("Microphone")),
    ("both", VOLUME_2, msg!("Both")),
];

const QUALITIES: [(&str, Msg); 3] = [
    ("low", msg!("Low")),
    ("medium", msg!("Medium")),
    ("high", msg!("High")),
];

/// How many pictures a second there are to choose among.
const RATES: [u64; 3] = [30, 60, 120];

/// What a codec is called.
fn codec_name(codec: &str) -> &'static str {
    match codec {
        "hevc" => "H.265",
        _ => "H.264",
    }
}

/// Whether a recording can begin.
#[derive(Clone, PartialEq)]
enum Able {
    /// The graphics card is being tried out.
    Unknown,
    Yes,
    /// It encodes, but not in the codec chosen.
    Otherwise(&'static str),
    No(String),
}

impl Able {
    fn of(status: &Value) -> Able {
        let Some(codecs) = status["codecs"].as_array() else {
            return Able::Unknown;
        };
        if codecs.is_empty() {
            Able::No(status["problem"].as_str().unwrap_or_default().to_owned())
        } else if codecs.contains(&status["codec"]) {
            Able::Yes
        } else {
            Able::Otherwise(codec_name(status["codec"].as_str().unwrap_or_default()))
        }
    }
}

/// One of the settings, as oriel-record says it is.
#[derive(Clone, Copy)]
struct Settings {
    status: Signal<Option<Value>>,
}

impl Settings {
    fn get(self, key: &str) -> Value {
        self.status
            .with(|s| s.as_ref().map(|s| s[key].clone()).unwrap_or_default())
    }

    fn word(self, key: &str) -> String {
        self.get(key).as_str().unwrap_or_default().to_owned()
    }
}

/// How long since a time in milliseconds since 1970, as `1:07`.
fn since(ms: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let s = now.saturating_sub(ms) / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// A signal set to the time every second while the page shows, for what
/// counts time to follow.
fn ticking() -> Signal<u64> {
    let tick = signal(0u64);
    spawn_local(async move {
        let mut every = interval(Duration::from_secs(1));
        loop {
            every.tick().await;
            tick.update(|t| *t += 1);
        }
    });
    tick
}

/// A path with the user's home as `~`.
fn short(path: &str, home: Option<&Path>) -> String {
    match home.and_then(|h| Path::new(path).strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.to_owned(),
    }
}

/// A row that says how a part is, and under it, while that part is the
/// one unfolded, what it can be.
fn fold<V: View>(
    unfolded: Signal<Option<Part>>,
    part: Part,
    glyph: Icon,
    name: Msg,
    now: impl Fn() -> String + 'static,
    body: impl Fn() -> V + 'static,
) -> El<kind::Div> {
    let mine = move || unfolded.get() == Some(part);
    let me = NodeRef::new();
    col()
        .node_ref(me)
        .child(
            row()
                .h(36.0)
                .padding(Edges::x(6.0))
                .gap(10.0)
                .items_center()
                .radius(6.0)
                .hover(|l| l.background(look().button_hover))
                .on_click(move |_| {
                    unfolded.update(|u| *u = if *u == Some(part) { None } else { Some(part) })
                })
                .child(icon(glyph).size(16.0, 16.0).symbolic())
                .child(text(name.text()).font_size(13.0).nowrap())
                .child(
                    row().grow().min_w(0.0).justify_end().child(
                        dim(now)
                            .font_size(12.0)
                            .min_w(0.0)
                            .nowrap()
                            .ellipsis(Ellipsis::End),
                    ),
                )
                .child(dynamic(move || {
                    icon(if mine() { CHEVRON_UP } else { CHEVRON_DOWN })
                        .size(14.0, 14.0)
                        .tint(|| look().card_dim)
                })),
        )
        .child(transition(mine, UNFOLD, move |t| {
            // It is all there from the start, and shows as far as it has
            // unfolded, the page scrolling along where that ends below it.
            let whole = NodeRef::new();
            let shown = whole.shown();
            let height = memo(move || shown.get().map_or(0.0, |s| s.rect.h) * t.get());
            effect(move || {
                height.get();
                if mine() {
                    me.scroll_into_view();
                }
            });
            div().clip().h(move || height.get()).child(
                // Under the row's name, past its icon.
                col()
                    .node_ref(whole)
                    .no_shrink()
                    .padding(Edges::new(0.0, 0.0, 6.0, 26.0))
                    .opacity(move || t.get())
                    .child(body()),
            )
        }))
}

/// A line of what is unfolded: a name, and what it is set with.
fn set_line(name: Msg, with: impl View) -> El<kind::Div> {
    row()
        .min_h(36.0)
        .padding(Edges::x(6.0))
        .gap(10.0)
        .items_center()
        .child(text(name.text()).font_size(13.0).nowrap().grow())
        .child(with)
}

/// A few to choose among, side by side in a groove, the chosen one filled.
fn segments<T: Clone + PartialEq + 'static>(
    options: impl IntoIterator<Item = (T, String)>,
    now: impl Fn() -> T + Clone + 'static,
    chose: impl Fn(T) + Clone + 'static,
) -> El<kind::Div> {
    let items: Vec<_> = options
        .into_iter()
        .map(|(value, name)| {
            let (now, chose, mine) = (now.clone(), chose.clone(), value.clone());
            let on = memo(move || now() == mine);
            div()
                .padding(Edges::xy(10.0, 3.0))
                .radius(5.0)
                .background(move || {
                    if on.get() {
                        look().selected
                    } else {
                        Color::TRANSPARENT
                    }
                })
                .color(move || {
                    if on.get() {
                        look().selected_text
                    } else {
                        look().menu_text
                    }
                })
                .hover(move |l| {
                    if on.get() {
                        l
                    } else {
                        l.background(look().button_hover)
                    }
                })
                .on_click(move |_| chose(value.clone()))
                .child(text(name).font_size(12.0).nowrap())
        })
        .collect();
    row()
        .no_shrink()
        .padding(2.0)
        .gap(2.0)
        .radius(7.0)
        .background(|| look().button)
        .focus_group(FocusGroup::horizontal())
        .children(items)
}

/// How the video is made and where it goes.
fn video(s: &Service, open: Signal<bool>) -> El<kind::Div> {
    let settings = Settings { status: s.status };
    let set = {
        let s = s.clone();
        move |key: &'static str, value: Value| s.tell(json!({"do": "set", key: value}))
    };
    let word = move |key: &'static str| move || settings.word(key);
    // Only what the graphics card encodes in.
    let codecs = memo(move || {
        ["h264", "hevc"]
            .into_iter()
            .filter(|c| {
                settings
                    .get("codecs")
                    .as_array()
                    .is_some_and(|all| all.iter().any(|a| a == c))
            })
            .collect::<Vec<_>>()
    });
    let set_codec = set.clone();
    let codec = dynamic(move || {
        let set = set_codec.clone();
        segments(
            codecs
                .get()
                .into_iter()
                .map(|c| (c.to_owned(), codec_name(c).to_owned())),
            word("codec"),
            move |c: String| set("codec", c.into()),
        )
    });
    let set_quality = set.clone();
    let set_rate = set.clone();
    let set_cursor = set.clone();
    let set_folder = s.clone();
    col()
        .child(set_line(msg!("Codec"), codec))
        .child(set_line(
            msg!("Quality"),
            segments(
                QUALITIES.map(|(q, words)| (q.to_owned(), words.text().to_owned())),
                word("quality"),
                move |q: String| set_quality("quality", q.into()),
            ),
        ))
        .child(set_line(
            msg!("Frame rate"),
            segments(
                RATES.map(|r| (r, r.to_string())),
                move || settings.get("fps").as_u64().unwrap_or(0),
                move |r: u64| set_rate("fps", r.into()),
            ),
        ))
        .child(set_line(
            msg!("File format"),
            segments(
                [("mp4", "MP4"), ("mkv", "MKV")].map(|(c, n)| (c.to_owned(), n.to_owned())),
                word("container"),
                move |c: String| set("container", c.into()),
            ),
        ))
        .child(set_line(
            msg!("Record the pointer"),
            switch(move || settings.get("cursor") == true)
                .on_change(move |on| set_cursor("cursor", on.into())),
        ))
        .child(
            row()
                .min_h(36.0)
                .padding(Edges::x(6.0))
                .gap(10.0)
                .items_center()
                .radius(6.0)
                .hover(|l| l.background(look().button_hover))
                .on_click(move |_| {
                    // The chooser is a window, which the panel would be over.
                    open.set(false);
                    choose_folder(&set_folder);
                })
                .child(text(tr!("Save to")).font_size(13.0).nowrap().no_shrink())
                .child(
                    row().grow().min_w(0.0).justify_end().child(
                        dim(move || {
                            let home = std::env::var_os("HOME").map(PathBuf::from);
                            short(&settings.word("folder"), home.as_deref())
                        })
                        .font_size(12.0)
                        .min_w(0.0)
                        .nowrap()
                        .ellipsis(Ellipsis::Middle),
                    ),
                )
                .child(icon(FOLDER_OPEN).size(14.0, 14.0).symbolic()),
        )
}

/// Asks the user for the folder recordings go to. The panel it was asked
/// for from is gone by the time they choose.
fn choose_folder(s: &Service) {
    let now = s
        .status
        .with_untracked(|s| {
            s.as_ref()
                .and_then(|s| s["folder"].as_str().map(PathBuf::from))
        })
        .unwrap_or_default();
    let link = s.link();
    let title = tr!("Choose where recordings are saved");
    std::thread::spawn(move || match chooser::pick_folder(title, &now) {
        Ok(Some(folder)) => match folder.to_str() {
            Some(folder) => link.tell(json!({"do": "set", "folder": folder})),
            None => log::warn!("{} is not UTF-8", folder.display()),
        },
        Ok(None) => {}
        Err(e) => log::warn!("{e}"),
    });
}

/// What would be recorded, how the last recording ended, and the button
/// that begins one.
fn idle(
    s: &Service,
    last: Memo<Option<Value>>,
    chosen: Signal<String>,
    unfolded: Signal<Option<Part>>,
    open: Signal<bool>,
) -> El<kind::Div> {
    let settings = Settings { status: s.status };
    let sound_now = move || {
        let now = settings.word("sound");
        SOUNDS
            .iter()
            .find(|(way, ..)| *way == now)
            .map_or(String::new(), |(_, _, words)| words.text().to_owned())
    };
    let sounds = {
        let s = s.clone();
        move || {
            col().children(
                SOUNDS
                    .iter()
                    .map(|&(way, glyph, words)| {
                        let s = s.clone();
                        choice(
                            glyph,
                            words.text().to_owned(),
                            "",
                            move || settings.word("sound") == way,
                            move || {
                                unfolded.set(None);
                                s.tell(json!({"do": "set", "sound": way}));
                            },
                        )
                    })
                    .collect::<Vec<_>>(),
            )
        }
    };
    let video_now = move || {
        let quality = settings.word("quality");
        let Some((_, words)) = QUALITIES.iter().find(|(q, _)| *q == quality) else {
            return String::new();
        };
        format!(
            "{} · {} · {}",
            codec_name(&settings.word("codec")),
            tr!("%1 quality", words.text()),
            tr!("%1 fps", settings.get("fps").as_u64().unwrap_or(0)),
        )
    };
    let able = move || {
        settings
            .status
            .with(|s| s.as_ref().map_or(Able::Unknown, Able::of))
    };
    let complaint = |words: String| dim(words).color(|| look().danger).padding(Edges::x(6.0));
    let video_of = s.clone();
    col()
        .grow()
        .gap(10.0)
        .child(
            scroll()
                .grow()
                // As tall as the page had for it when the page had a height
                // of its own; what unfolds past that scrolls.
                .max_h(260.0)
                // Its bar is beside the rows, in the panel's own edge.
                .margin(Edges::new(0.0, -EDGE, 0.0, 0.0))
                .padding(Edges::new(0.0, EDGE, 0.0, 0.0))
                .scrollbar(Scrollbar::Always)
                .child(show(
                    || outputs().len() > 1,
                    move || {
                        fold(
                            unfolded,
                            Part::Screen,
                            MONITOR,
                            msg!("Screen"),
                            move || chosen.get(),
                            move || col().child(screen_list(chosen, move || unfolded.set(None))),
                        )
                    },
                ))
                .child(fold(
                    unfolded,
                    Part::Sound,
                    VOLUME_2,
                    msg!("Sound"),
                    sound_now,
                    sounds,
                ))
                .child(fold(
                    unfolded,
                    Part::Video,
                    VIDEO,
                    msg!("Video"),
                    video_now,
                    move || video(&video_of, open),
                ))
                .child(dynamic(move || last.with(|r| r.as_ref().map(ended)))),
        )
        .child(choose(able, move |able| match able {
            Able::Yes => button(tr!("Start Recording"))
                .primary()
                .on_click(move || {
                    open.set(false);
                    countdown::begin(chosen.get_untracked());
                })
                .el()
                .any(),
            Able::Otherwise(codec) => complaint(tr!(
                "This graphics card cannot encode %1. Choose another codec",
                codec
            ))
            .any(),
            Able::No(why) => complaint(tr!("This graphics card cannot record: %1", why)).any(),
            Able::Unknown => dim(tr!("Checking the graphics card…"))
                .padding(Edges::x(6.0))
                .any(),
        }))
}

/// The recording under way: how long it has gone on, and the way to stop it.
fn busy(s: &Service, running: Memo<Option<Value>>, tick: Signal<u64>) -> El<kind::Div> {
    let stop = s.clone();
    let how = move || {
        tick.get();
        running.with(|r| match r {
            Some(r) if r["state"] == "recording" => since(r["since"].as_u64().unwrap_or(0)),
            _ => tr!("Starting…").to_owned(),
        })
    };
    let output = move || {
        running.with(|r| {
            r.as_ref()
                .and_then(|r| r["output"].as_str().map(str::to_owned))
                .unwrap_or_default()
        })
    };
    under_way(
        how,
        move || format!("{} · {}", tr!("Recording"), output()),
        button(tr!("Stop"))
            .danger()
            .on_click(move || stop.tell(json!({"do": "stop"}))),
    )
}

/// The recording about to begin: in how many seconds, and the way to call
/// it off.
fn counting() -> El<kind::Div> {
    let now = countdown::now();
    let left = move || {
        now.with(|c| match c {
            Some(c) if c.left > 0 => c.left.to_string(),
            _ => tr!("Starting…").to_owned(),
        })
    };
    let output = move || now.with(|c| c.as_ref().map(|c| c.output.clone()).unwrap_or_default());
    under_way(
        left,
        move || tr!("About to record %1", output()),
        button(tr!("Cancel")).on_click(countdown::cancel),
    )
}

/// What the page shows in place of the rows: a time, what it is of, and
/// the button to end it.
fn under_way(
    time: impl Fn() -> String + 'static,
    what: impl Fn() -> String + 'static,
    end: impl View,
) -> El<kind::Div> {
    col()
        .grow()
        .gap(10.0)
        .child(
            col()
                .grow()
                .center()
                .gap(6.0)
                .child(icon(CIRCLE_DOT).size(32.0, 32.0).tint(|| look().danger))
                .child(text(time).font_size(28.0).bold())
                .child(dim(what)),
        )
        .child(end)
}

/// How the last recording ended: where it is, or why it failed.
fn ended(r: &Value) -> El<kind::Div> {
    let path = r["path"].as_str().unwrap_or_default().to_owned();
    let file = path.rsplit('/').next().unwrap_or_default().to_owned();
    match r["error"].as_str() {
        Some(e) if r["state"] == "failed" => col()
            .padding(Edges::x(6.0))
            .child(dim(tr!("The recording failed: %1", e)).color(|| look().danger)),
        _ => col()
            .gap(6.0)
            .padding(Edges::new(6.0, 0.0, 0.0, 0.0))
            .child(line())
            .child(choice(
                FOLDER_OPEN,
                file,
                tr!("Saved · open the folder"),
                || false,
                move || {
                    if let Some(folder) = Path::new(&path).parent() {
                        crate::apps::open(&folder.to_string_lossy());
                    }
                },
            )),
    }
}

pub fn page(page: Signal<Page>, open: Signal<bool>) -> El<kind::Div> {
    let s = services::record();
    let jobs = s.jobs;
    let chosen = signal(String::new());
    keep_a_screen(chosen);
    let unfolded = signal(None::<Part>);
    let counted = countdown::now();
    let running = memo(move || jobs.with(|j| j.iter().find(|r| !over(r)).cloned()));
    let last = memo(move || jobs.with(|j| j.iter().find(|r| over(r)).cloned()));
    let tick = ticking();
    col()
        .grow()
        .gap(6.0)
        .child(heading(page, msg!("Screen Recording"), None))
        .child(choose(
            move || {
                if running.with(Option::is_some) {
                    Shown::Busy
                } else if counted.with(Option::is_some) {
                    Shown::Counting
                } else {
                    Shown::Idle
                }
            },
            move |shown| match shown {
                Shown::Idle => idle(&s, last, chosen, unfolded, open),
                Shown::Counting => counting(),
                Shown::Busy => busy(&s, running, tick),
            },
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_home_is_written_short() {
        let home = Some(Path::new("/home/a"));
        assert_eq!(short("/home/a/Videos", home), "~/Videos");
        assert_eq!(short("/home/a", home), "~");
        assert_eq!(short("/home/ab", home), "/home/ab");
        assert_eq!(short("/srv/a", None), "/srv/a");
    }

    #[test]
    fn recording_waits_for_a_codec_there_is() {
        let of = |s: Value| Able::of(&s);
        assert!(of(json!({"codecs": null, "codec": "h264"})) == Able::Unknown);
        assert!(of(json!({"codecs": ["h264"], "codec": "h264"})) == Able::Yes);
        assert!(of(json!({"codecs": ["h264"], "codec": "hevc"})) == Able::Otherwise("H.265"));
        assert!(
            of(json!({"codecs": [], "problem": "why", "codec": "h264"})) == Able::No("why".into())
        );
    }
}
