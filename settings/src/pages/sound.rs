//! Sound: which device plays and which records, how loud each is, and how
//! loud each program is that is playing. All of it is PipeWire's, asked
//! and told through its PulseAudio side (`crate::machine::sound`), every
//! second while the page shows. Besides, whether oriel-desk pauses the
//! players when the headphones are taken out (`pause-unplugged` in
//! `oriel.desk`, on while unset).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use oriel_ui::*;
use oriel_ui_widgets::*;

use crate::kit::{self, card, line, section, select_of, slider_line};
use crate::lang::{Msg, msg, tr};
use crate::machine::sound::{self, Kind, Mixer, Node};
use crate::service::{DESK, Services};
use crate::system::poll;

/// What the sound server says, or that it could not be reached.
#[derive(Clone, Default, PartialEq)]
struct Sound {
    there: bool,
    mixer: Mixer,
}

fn sound() -> Sound {
    match sound::read() {
        Ok(mixer) => Sound { there: true, mixer },
        Err(_) => Sound::default(),
    }
}

fn tell(work: impl FnOnce() -> Result<(), String> + Send + 'static, again: Signal<u32>) {
    background(work, move |_| again.update(|n| *n += 1));
}

pub fn page(s: Services) -> El {
    let (known, again) = poll(Duration::from_secs(1), sound);
    let get = move || known.get().unwrap_or_default();
    // What a slider was last moved to, shown for a moment over what the
    // server says, so that it does not jump back while dragged.
    let moved = signal(HashMap::<String, (f32, Instant)>::new());
    let shown = move |n: &Node| {
        moved
            .with(|m| {
                m.get(&n.id)
                    .filter(|(_, at)| at.elapsed() < Duration::from_millis(1500))
                    .map(|(v, _)| *v)
            })
            .unwrap_or(n.volume)
    };

    // How loud one node is, with a button that silences it.
    let level = move |kind: Kind,
                      title: Option<String>,
                      find: std::rc::Rc<dyn Fn(&Mixer) -> Option<Node>>| {
        let f1 = find.clone();
        let f2 = find.clone();
        let f3 = find.clone();
        let node = move || f1(&get().mixer);
        let node2 = move || f2(&get().mixer);
        let muted = move || node2().is_some_and(|n| n.muted);
        let title = title.unwrap_or_else(|| tr!("Volume").to_owned());
        slider_line(
            title,
            move || match node() {
                Some(n) if n.muted => tr!("Muted").to_owned(),
                Some(n) => format!("{}%", (shown(&n) * 100.0).round()),
                None => String::new(),
            },
            (msg!("Quiet"), msg!("Loud")),
            (0.0, 1.0),
            {
                let find = find.clone();
                move || find(&get().mixer).map_or(0.0, |n| shown(&n))
            },
            move |v| {
                let Some(n) = f3(&known.get_untracked().unwrap_or_default().mixer) else {
                    return;
                };
                moved.update(|m| {
                    m.insert(n.id.clone(), (v, Instant::now()));
                });
                tell(move || sound::set_volume(kind, &n, v), again)
            },
        )
        .trailing(
            button(move || if muted() { tr!("Unmute") } else { tr!("Mute") }.to_owned())
                .ghost()
                .on_click(move || {
                    if let Some(n) = find(&get().mixer) {
                        tell(move || sound::set_mute(kind, &n, !n.muted), again)
                    }
                }),
        )
    };

    let device = move |kind: Kind, title: Msg, none: Msg| {
        let nodes = move || match kind {
            Kind::Sink => get().mixer.sinks,
            _ => get().mixer.sources,
        };
        let current = move || match kind {
            Kind::Sink => get().mixer.sink,
            _ => get().mixer.source,
        };
        let has = move || !nodes().is_empty();
        card()
            .child(show(
                move || known.with(Option::is_some) && !has(),
                move || line(none.text()).el(),
            ))
            .child(show(has, move || {
                line(title.text())
                    .trailing(select_of(
                        move || nodes().into_iter().map(|n| (n.id, n.name)).collect(),
                        current,
                        move |id: String| tell(move || sound::set_default(kind, &id), again),
                    ))
                    .el()
            }))
            .child(show(
                move || nodes().iter().any(|n| n.id == current()),
                move || {
                    level(
                        kind,
                        None,
                        std::rc::Rc::new(move |s: &Mixer| {
                            let (list, id) = match kind {
                                Kind::Sink => (&s.sinks, &s.sink),
                                _ => (&s.sources, &s.source),
                            };
                            list.iter().find(|n| n.id == *id).cloned()
                        }),
                    )
                    .el()
                },
            ))
    };

    kit::page()
        .child(show(
            move || known.with(|k| k.as_ref().is_some_and(|k| !k.there)),
            || {
                kit::notice(
                    tr!("No sound server"),
                    tr!("PipeWire's PulseAudio socket could not be reached"),
                )
            },
        ))
        .child(
            section(tr!("Output"))
                .child(device(
                    Kind::Sink,
                    msg!("Output device"),
                    msg!("No output device"),
                ))
                .child(unplugged(s)),
        )
        .child(section(tr!("Input")).child(device(
            Kind::Source,
            msg!("Input device"),
            msg!("No input device"),
        )))
        .child(
            section(tr!("Applications")).child(
                card().child(
                    for_each(
                        move || {
                            get()
                                .mixer
                                .streams
                                .into_iter()
                                .map(|n| (n.id, n.name))
                                .collect::<Vec<_>>()
                        },
                        |(id, name): &(String, String)| format!("{id}:{name}"),
                        move |(id, name)| {
                            level(
                                Kind::Stream,
                                Some(name),
                                std::rc::Rc::new(move |s: &Mixer| {
                                    s.streams.iter().find(|n| n.id == id).cloned()
                                }),
                            )
                            .el()
                        },
                    )
                    .fallback(|| line(tr!("No application is playing sound")).el()),
                ),
            ),
        )
        .any()
}

/// Whether the players are paused when the headphones are taken out.
fn unplugged(s: Services) -> El<kind::Div> {
    let off = move || s.config.with(Option::is_none);
    let on = move || {
        s.get(DESK, "pause-unplugged")
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
    };
    card().child(
        line(tr!("Pause when headphones are unplugged"))
            .desc(tr!("What is playing stops when the headphones it plays into are pulled out or disconnected, rather than going on aloud"))
            .disabled(off)
            .trailing(switch(on).on_change(move |v| s.set(DESK, "pause-unplugged", v.into()))),
    )
}
