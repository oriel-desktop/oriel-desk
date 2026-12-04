//! The displays: of one of them its scale, how often it shows a new
//! picture, which way round it is turned, whether it is the first and
//! HDR; or where they all are among
//! each other. What is changed here is a draft until it is applied, kept
//! while the window is open (`Services::draft`); applied, the compositor
//! tries it (`try-output`), and it stays only if that is confirmed in time
//! (`keep-outputs`): a display that went dark in what was asked of it
//! comes back by itself.

use std::time::Duration;

use oriel_ui::*;
use oriel_ui_widgets::*;
use serde_json::{Map, Value, json};

use crate::kit::{self, card, line, look, section, segmented, select_of, slider_line};
use crate::lang::{count, msg, tr};
use crate::service::{Service, Services};

const SCALES: [f64; 7] = [1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

/// Where an output would be and how large, in logical pixels.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

/// The outputs and what is drafted of them, worked out together.
struct Outputs {
    all: Vec<Value>,
    draft: Map<String, Value>,
}

fn name(o: &Value) -> String {
    o["name"].as_str().unwrap_or_default().to_owned()
}

fn position(x: f64, y: f64) -> [i32; 2] {
    [x.round() as i32, y.round() as i32]
}

impl Outputs {
    fn decided(&self, o: &Value) -> Value {
        self.draft
            .get(&name(o))
            .cloned()
            .unwrap_or_else(|| o["decided"].clone())
    }

    fn scale(&self, o: &Value) -> f64 {
        self.decided(o)["scale"]
            .as_f64()
            .or_else(|| o["scale"].as_f64())
            .unwrap_or(1.0)
    }

    /// How much larger an output is at a scale than at the one it has: a
    /// monitor has the pixels it has, so a larger scale makes it smaller.
    fn grown(&self, o: &Value, scale: f64) -> f64 {
        if o["fixed"] == true {
            o["scale"].as_f64().unwrap_or(1.0) / scale
        } else {
            1.0
        }
    }

    /// How far an output is turned clockwise, in degrees: what is to
    /// be, or is.
    fn rotation(&self, o: &Value) -> u64 {
        self.decided(o)["rotation"].as_u64().unwrap_or(0)
    }

    /// How large an output would be at a scale and turned so far: on its
    /// side, as wide as it is high now.
    fn size(&self, o: &Value, scale: f64, rotation: u64) -> (f64, f64) {
        let (r, by) = (&o["rect"], self.grown(o, scale));
        let w = (r[2].as_f64().unwrap_or(0.0) * by).round();
        let h = (r[3].as_f64().unwrap_or(0.0) * by).round();
        let now = o["rotation"].as_u64().unwrap_or(0);
        match (rotation / 90 + now / 90) % 2 {
            1 => (h, w),
            _ => (w, h),
        }
    }

    fn rect(&self, o: &Value) -> Rect {
        let r = &o["rect"];
        let at = &self.decided(o)["position"];
        let (x, y) = match (at[0].as_f64(), at[1].as_f64()) {
            (Some(x), Some(y)) => (x, y),
            _ => (r[0].as_f64().unwrap_or(0.0), r[1].as_f64().unwrap_or(0.0)),
        };
        let (w, h) = self.size(o, self.scale(o), self.rotation(o));
        Rect { x, y, w, h }
    }

    /// The same draft with something else decided for some outputs.
    fn drafted(&self, changes: Vec<(&Value, Value)>) -> Map<String, Value> {
        let mut next = self.draft.clone();
        for (o, change) in changes {
            let mut d = next
                .get(&name(o))
                .cloned()
                .unwrap_or_else(|| o["decided"].clone());
            if let (Some(d), Some(c)) = (d.as_object_mut(), change.as_object()) {
                d.extend(c.clone());
            }
            next.insert(name(o), d);
        }
        next
    }

    /// Whether an output is the first: the one that is to be, or is.
    fn first(&self, o: &Value) -> bool {
        let wanted = self.all.iter().find(|x| {
            self.draft
                .get(&name(x))
                .is_some_and(|d| d["primary"] == true)
        });
        wanted
            .or(self.all.first())
            .is_some_and(|w| name(w) == name(o))
    }

    /// Another scale or rotation (`change`) makes an output another size.
    /// Where the outputs were put by hand, those to the right of it and
    /// below it move along.
    fn reshape(&self, o: &Value, mut change: Value) -> Map<String, Value> {
        let placed = self
            .all
            .iter()
            .any(|x| !self.decided(x)["position"].is_null());
        let before = self.rect(o);
        let scale = change["scale"].as_f64().unwrap_or(self.scale(o));
        let rotation = change["rotation"].as_u64().unwrap_or(self.rotation(o));
        let (w, h) = self.size(o, scale, rotation);
        let (wider, taller) = (w - before.w, h - before.h);
        if placed {
            change["position"] = json!(position(before.x, before.y));
        }
        let mut changes = vec![(o, change)];
        if placed {
            for other in self.all.iter().filter(|x| name(x) != name(o)) {
                let at = self.rect(other);
                let x = at.x
                    + if at.x >= before.x + before.w {
                        wider
                    } else {
                        0.0
                    };
                let y = at.y
                    + if at.y >= before.y + before.h {
                        taller
                    } else {
                        0.0
                    };
                changes.push((other, json!({"position": position(x, y)})));
            }
        }
        self.drafted(changes)
    }

    /// Where an output let go of somewhere goes: against the nearest edge
    /// of another that leaves it on top of none, with its own edges in
    /// line with that one's where they nearly are.
    fn placing(&self, o: &Value, x: f64, y: f64) -> Option<(f64, f64)> {
        let mine = self.rect(o);
        let others: Vec<Rect> = self
            .all
            .iter()
            .filter(|x| name(x) != name(o))
            .map(|x| self.rect(x))
            .collect();
        let within = |v: f64, lo: f64, hi: f64| v.max(lo).min(hi);
        let lined = |v: f64, lo: f64, hi: f64| {
            if (v - lo).abs() < 80.0 {
                lo
            } else if (v - hi).abs() < 80.0 {
                hi
            } else {
                v
            }
        };
        let mut best: Option<(f64, (f64, f64))> = None;
        for b in &others {
            let along = lined(
                within(y, b.y - mine.h + 1.0, b.y + b.h - 1.0),
                b.y,
                b.y + b.h - mine.h,
            );
            let across = lined(
                within(x, b.x - mine.w + 1.0, b.x + b.w - 1.0),
                b.x,
                b.x + b.w - mine.w,
            );
            for (left, top) in [
                (b.x - mine.w, along),
                (b.x + b.w, along),
                (across, b.y - mine.h),
                (across, b.y + b.h),
            ] {
                let covers = |r: &Rect| {
                    left < r.x + r.w && r.x < left + mine.w && top < r.y + r.h && r.y < top + mine.h
                };
                let far = (left - x).hypot(top - y);
                if !others.iter().any(covers) && best.is_none_or(|(f, _)| far < f) {
                    best = Some((far, (left, top)));
                }
            }
        }
        best.map(|(_, at)| at)
    }

    /// Where an output goes when it is moved one way with an arrow: the
    /// next place it can have that is that way, and not aside.
    fn nudged(&self, o: &Value, (dx, dy): (f64, f64)) -> Option<(f64, f64)> {
        let from = self.rect(o);
        // As far as past all of them.
        let far: f64 = (self.all.iter().map(|x| self.rect(x)))
            .map(|r| if dx != 0.0 { r.w } else { r.h })
            .sum::<f64>()
            * 2.0;
        let steps = (1..).map(|n| f64::from(n) * 40.0);
        steps.take_while(|d| *d <= far).find_map(|d| {
            let at = self.placing(o, from.x + dx * d, from.y + dy * d)?;
            let (x, y) = (at.0 - from.x, at.1 - from.y);
            // Those that touch overlap along their edge by one at least,
            // which is how much aside turning a corner takes.
            let (along, aside) = (x * dx + y * dy, x * dy + y * dx);
            (along > 2.0 && aside.abs() <= 2.0).then_some(at)
        })
    }

    /// An output is put there, and all of them are then where they were
    /// put, counted from the top left of them all.
    fn place(&self, o: &Value, at: (f64, f64)) -> Map<String, Value> {
        let places: Vec<(f64, f64)> = self
            .all
            .iter()
            .map(|x| {
                if name(x) == name(o) {
                    at
                } else {
                    let r = self.rect(x);
                    (r.x, r.y)
                }
            })
            .collect();
        let left = places.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
        let top = places.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
        self.drafted(
            self.all
                .iter()
                .zip(places)
                .map(|(x, p)| (x, json!({"position": position(p.0 - left, p.1 - top)})))
                .collect(),
        )
    }
}

pub fn page(s: Services, tab: usize) -> El {
    let told = memo(move || s.compositor.with(|c| c.as_ref().map(|c| c.outputs.clone())));
    let all = memo(move || {
        told.with(|t| {
            t.as_ref()
                .and_then(|t| t["outputs"].as_array().cloned())
                .unwrap_or_default()
        })
    });
    let outputs = move || Outputs {
        all: all.get(),
        draft: s.draft.get(),
    };
    // The one the settings are about: the one chosen, else the first.
    let current = memo(move || {
        let all = all.get();
        let chosen = s.screen.get();
        all.iter()
            .find(|o| name(o) == chosen)
            .or(all.first())
            .cloned()
    });
    // For how many seconds what is tried still stays, counted here.
    let left = signal(0u64);
    effect(move || {
        left.set(told.with(|t| t.as_ref().and_then(|t| t["trying"].as_u64()).unwrap_or(0)))
    });
    spawn_local(async move {
        let mut tick = interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            if left.get_untracked() > 0 {
                left.update(|l| *l -= 1);
            }
        }
    });

    let bar = move || {
        show(
            move || left.get() > 0 || !s.draft.with(Map::is_empty),
            move || {
                card().child(
                    line(move || {
                        let n = left.get() as usize;
                        if n > 0 {
                            count!(
                                n,
                                "Keep these settings? Reverting in %1 second",
                                "Keep these settings? Reverting in %1 seconds",
                            )
                        } else {
                            tr!("Unsaved changes").to_owned()
                        }
                    })
                    .trailing(
                        button(move || {
                            if left.get() > 0 { tr!("Revert") } else { tr!("Cancel") }.to_owned()
                        })
                        .on_click(move || {
                            if left.get_untracked() > 0 {
                                s.tell(Service::Compositor, json!({"do": "revert-outputs"}));
                            } else {
                                s.draft.set(Map::new());
                            }
                        }),
                    )
                    .trailing(
                        button(move || {
                            if left.get() > 0 { tr!("Keep changes") } else { tr!("Apply") }
                            .to_owned()
                        })
                        .primary()
                        .on_click(move || {
                            if left.get_untracked() > 0 {
                                s.tell(Service::Compositor, json!({"do": "keep-outputs"}));
                                left.set(0);
                                return;
                            }
                            // The one that is to be the first is said last:
                            // saying it takes that away from the others.
                            let draft = s.draft.get_untracked();
                            let mut names: Vec<&String> = draft.keys().collect();
                            names.sort_by_key(|n| draft[*n]["primary"] == true);
                            let requests = names
                                .into_iter()
                                .map(|n| json!({"do": "try-output", "output": n, "settings": draft[n]}))
                                .collect();
                            s.tell_all(Service::Compositor, requests);
                            s.draft.set(Map::new());
                        }),
                    ),
                )
            },
        )
    };

    let none = show(
        move || all.with(Vec::is_empty),
        || {
            kit::notice(
                tr!("No displays"),
                tr!("The compositor here has not said which displays it has"),
            )
        },
    );

    if tab == 1 {
        return kit::page()
            .child(none)
            .child(arrangement(s, all, current))
            .child(bar())
            .any();
    }

    let desc = move || {
        current.with(|o| {
            o.as_ref()
                .map(|o| {
                    format!(
                        "{} · {} × {}",
                        o["description"].as_str().unwrap_or_default(),
                        o["pixels"][0],
                        o["pixels"][1]
                    )
                })
                .unwrap_or_default()
        })
    };
    let change = move |o: &Value, c: Value| s.draft.set(outputs().drafted(vec![(o, c)]));
    let set_hdr = move |c: Value| {
        let Some(o) = current.get_untracked() else {
            return;
        };
        let mut hdr = outputs().decided(&o)["hdr"].clone();
        if let (Some(h), Some(c)) = (hdr.as_object_mut(), c.as_object()) {
            h.extend(c.clone());
        }
        change(&o, json!({"hdr": hdr}));
    };
    let hdr = move || {
        current
            .get()
            .map(|o| outputs().decided(&o)["hdr"].clone())
            .unwrap_or_default()
    };
    kit::page()
        .child(none)
        .child(show(move || current.with(Option::is_some), move || {
            section("").child(
                card()
                    .child(choose(move || all.with(|all| all.iter().map(name).collect::<Vec<_>>()), move |names| {
                        let n = names.len();
                        let names: Vec<(String, String)> = names.into_iter().map(|n| (n.clone(), n)).collect();
                        let now = move || current.get().map(|o| name(&o)).unwrap_or_default();
                        let pick = move |v: String| s.screen.set(v);
                        if n == 1 {
                            line(move || {
                                current.get().map(|o| {
                                    let (n, d) = (name(&o), o["description"].as_str().unwrap_or_default().to_owned());
                                    if n == d { n } else { format!("{n} · {d}") }
                                }).unwrap_or_default()
                            })
                            .desc(move || current.get().map(|o| format!("{} × {}", o["pixels"][0], o["pixels"][1])).unwrap_or_default())
                            .el()
                        } else if n <= 3 {
                            line(tr!("Display")).desc(desc).trailing(segmented(names, now, pick)).el()
                        } else {
                            line(tr!("Display")).desc(desc).trailing(select_of(move || names.clone(), now, pick)).el()
                        }
                    }))
                    .child(show(move || all.with(|a| a.len() > 1), move || {
                        line(tr!("Primary display"))
                            .desc(tr!("What does not say which display it is on shows on this one"))
                            .trailing(
                                switch(move || current.get().is_some_and(|o| outputs().first(&o))).on_change(move |_| {
                                    // One of them is the first: another can
                                    // only be made it instead.
                                    let Some(o) = current.get_untracked() else { return };
                                    let os = outputs();
                                    if os.first(&o) {
                                        return;
                                    }
                                    let mut changes: Vec<(&Value, Value)> = os
                                        .all
                                        .iter()
                                        .filter(|x| name(x) != name(&o) && os.decided(x)["primary"] == true)
                                        .map(|x| (x, json!({"primary": false})))
                                        .collect();
                                    changes.push((&o, json!({"primary": true})));
                                    s.draft.set(os.drafted(changes));
                                }),
                            )
                            .el()
                    })),
            )
        }))
        .child(show(
            move || current.with(|o| o.as_ref().is_some_and(|o| o["scales"] == true || o["rates"].as_array().is_some_and(|r| r.len() > 1))),
            move || {
                section(tr!("Picture")).child(
                    card()
                        .child(show(move || current.with(|o| o.as_ref().is_some_and(|o| o["scales"] == true)), move || {
                            line(tr!("Scale"))
                                .desc(tr!("How large the interface and text are; the larger, the less fits on the screen"))
                                .trailing(select_of(
                                    move || {
                                        let now = current.get().map(|o| outputs().scale(&o)).unwrap_or(1.0);
                                        let mut all: Vec<f64> = SCALES.to_vec();
                                        if !all.contains(&now) {
                                            all.push(now);
                                            all.sort_by(f64::total_cmp);
                                        }
                                        all.into_iter().map(|s| ((s * 100.0).round() as u32, format!("{}%", (s * 100.0).round()))).collect()
                                    },
                                    move || current.get().map(|o| (outputs().scale(&o) * 100.0).round() as u32).unwrap_or(100),
                                    move |v: u32| {
                                        if let Some(o) = current.get_untracked() {
                                            s.draft.set(outputs().reshape(&o, json!({"scale": f64::from(v) / 100.0})))
                                        }
                                    },
                                ))
                                .el()
                        }))
                        .child(show(move || current.with(|o| o.as_ref().is_some_and(|o| o["scales"] == true)), move || {
                            line(tr!("Orientation"))
                                .desc(tr!("For a display that stands on its side or upside down; what it points at with touch or a pen turns with it"))
                                .trailing(select_of(
                                    || {
                                        [
                                            (0, tr!("Landscape")),
                                            (90, tr!("Portrait, turned clockwise")),
                                            (180, tr!("Landscape, upside down")),
                                            (270, tr!("Portrait, turned counterclockwise")),
                                        ]
                                        .map(|(r, label)| (r, label.to_owned()))
                                        .to_vec()
                                    },
                                    move || current.get().map(|o| outputs().rotation(&o)).unwrap_or(0),
                                    move |v: u64| {
                                        if let Some(o) = current.get_untracked() {
                                            s.draft.set(outputs().reshape(&o, json!({"rotation": v})))
                                        }
                                    },
                                ))
                                .el()
                        }))
                        .child(show(move || current.with(|o| o.as_ref().is_some_and(|o| o["rates"].as_array().is_some_and(|r| r.len() > 1))), move || {
                            line(tr!("Refresh rate"))
                                .desc(tr!("How many times a second the picture changes; the higher, the smoother things move"))
                                .trailing(select_of(
                                    move || {
                                        current.get().and_then(|o| o["rates"].as_array().cloned()).unwrap_or_default()
                                            .iter()
                                            .filter_map(Value::as_u64)
                                            .map(|r| (r, format!("{r} Hz")))
                                            .collect()
                                    },
                                    move || current.get().and_then(|o| outputs().decided(&o)["refresh"].as_u64().or(o["refresh"].as_u64())).unwrap_or(0),
                                    move |v: u64| {
                                        if let Some(o) = current.get_untracked() {
                                            change(&o, json!({"refresh": v}))
                                        }
                                    },
                                ))
                                .el()
                        })),
                )
            },
        ))
        .child(show(move || current.with(|o| o.as_ref().is_some_and(|o| o["hdr"]["available"] == true)), move || {
            let on = move || hdr()["enabled"] == true;
            let white = move || hdr()["white"].as_f64().unwrap_or(203.0) as f32;
            section("HDR").child(
                card()
                    .child(
                        line("HDR")
                            .desc(tr!("Highlights in videos and games are brighter; the rest looks the same"))
                            .trailing(switch(on).on_change(move |v| set_hdr(json!({"enabled": v})))),
                    )
                    .child(
                        slider_line(
                            tr!("Brightness of white"),
                            move || if on() { format!("{} cd/m²", white().round()) } else { tr!("Turn on HDR to use this").to_owned() },
                            (msg!("Dim"), msg!("Bright")),
                            (80.0, 1000.0),
                            white,
                            move |v| set_hdr(json!({"white": v.round() as u32})),
                        )
                        .sub()
                        .disabled(move || !on()),
                    ),
            )
        }))
        .child(bar())
        .any()
}

/// The outputs as they lie among each other, to drag into place.
fn arrangement(s: Services, all: Memo<Vec<Value>>, current: Memo<Option<Value>>) -> Show {
    show(
        move || !all.with(Vec::is_empty),
        move || {
            let area = NodeRef::<kind::Div>::new();
            let shown = area.shown();
            let width = move || shown.with(|s| s.map_or(600.0, |s| s.rect.w as f64));
            const HEIGHT: f64 = 280.0;
            let rects = move || {
                let os = Outputs {
                    all: all.get(),
                    draft: s.draft.get(),
                };
                os.all
                    .iter()
                    .map(|o| (name(o), os.rect(o)))
                    .collect::<Vec<_>>()
            };
            // How small they are drawn: so small that they fit wherever they
            // are dragged; and where the middle of them all is.
            let fit = move || {
                let r = rects();
                let sum_w: f64 = r.iter().map(|(_, r)| r.w).sum();
                let sum_h: f64 = r.iter().map(|(_, r)| r.h).sum();
                let by = ((width() - 48.0) / sum_w.max(1.0)).min((HEIGHT - 48.0) / sum_h.max(1.0));
                let west = r.iter().map(|(_, r)| r.x).fold(f64::INFINITY, f64::min);
                let east = r
                    .iter()
                    .map(|(_, r)| r.x + r.w)
                    .fold(f64::NEG_INFINITY, f64::max);
                let north = r.iter().map(|(_, r)| r.y).fold(f64::INFINITY, f64::min);
                let south = r
                    .iter()
                    .map(|(_, r)| r.y + r.h)
                    .fold(f64::NEG_INFINITY, f64::max);
                (by, (west + east) / 2.0, (north + south) / 2.0)
            };
            let several = move || all.with(|a| a.len() > 1);
            section("")
            .child(kit::note(move || {
                if several() {
                    tr!("Drag the displays into place, or move one with the arrow keys. The one chosen is the one the Settings tab is about")
                } else {
                    tr!("There is only one display; there is nothing to arrange")
                }
                .to_owned()
            }))
            .child(show(several, move || {
                card().child(
                    div()
                        .node_ref(area)
                        .h(HEIGHT as f32)
                        .clip()
                        .child(for_each(
                            move || all.get().iter().map(name).collect::<Vec<_>>(),
                            String::clone,
                            move |n| {
                                let moved = signal((0.0f64, 0.0f64));
                                let rect = {
                                    let n = n.clone();
                                    move || rects().into_iter().find(|(x, _)| *x == n).map(|(_, r)| r).unwrap_or(Rect { x: 0.0, y: 0.0, w: 0.0, h: 0.0 })
                                };
                                let place = {
                                    let rect = rect.clone();
                                    move || {
                                        let (by, cx, cy) = fit();
                                        let r = rect();
                                        let (mx, my) = moved.get();
                                        (width() / 2.0 + (r.x - cx) * by + mx, HEIGHT / 2.0 + (r.y - cy) * by + my, r.w * by, r.h * by)
                                    }
                                };
                                let chosen = {
                                    let n = n.clone();
                                    move || current.with(|c| c.as_ref().is_some_and(|c| name(c) == n))
                                };
                                let first = {
                                    let n = n.clone();
                                    move || {
                                        let os = Outputs { all: all.get(), draft: s.draft.get() };
                                        os.all.iter().find(|o| name(o) == n).is_some_and(|o| os.first(o))
                                    }
                                };
                                let (p1, p2, p3, p4) = (place.clone(), place.clone(), place.clone(), place.clone());
                                let (c1, c2, c3, c4) = (chosen.clone(), chosen.clone(), chosen.clone(), chosen.clone());
                                let pick = n.clone();
                                let dropped = n.clone();
                                let rect2 = rect.clone();
                                let mine = n.clone();
                                let arrow = move |k: &Key| {
                                    let way = if k.is(Keysym::Left) {
                                        (-1.0, 0.0)
                                    } else if k.is(Keysym::Right) {
                                        (1.0, 0.0)
                                    } else if k.is(Keysym::Up) {
                                        (0.0, -1.0)
                                    } else if k.is(Keysym::Down) {
                                        (0.0, 1.0)
                                    } else {
                                        return false;
                                    };
                                    s.screen.set(mine.clone());
                                    let os = Outputs { all: all.get_untracked(), draft: s.draft.get_untracked() };
                                    if let Some(o) = os.all.iter().find(|o| name(o) == mine)
                                        && let Some(at) = os.nudged(o, way)
                                    {
                                        s.draft.set(os.place(o, at));
                                    }
                                    true
                                };
                                col()
                                    .absolute()
                                    .left(move || p1().0 as f32)
                                    .top(move || p2().1 as f32)
                                    .size(move || p3().2 as f32, move || p4().3 as f32)
                                    .center()
                                    .radius(8.0)
                                    .z(move || if moved.get() != (0.0, 0.0) { 1 } else { 0 })
                                    .background(move || if c1() { look().accent_subtle } else { look().track })
                                    .border(move || if c2() { 2.0 } else { 1.0 }, move || if c3() { look().accent } else { look().control })
                                    .on_key(arrow)
                                    .on_click(move |_| s.screen.set(pick.clone()))
                                    .on_drag(move |d| match d.phase {
                                        Phase::Start | Phase::Update => {
                                            s.screen.set(dropped.clone());
                                            moved.update(|m| {
                                                m.0 += f64::from(d.delta.x);
                                                m.1 += f64::from(d.delta.y);
                                            })
                                        }
                                        Phase::End | Phase::Cancel => {
                                            let (mx, my) = moved.get_untracked();
                                            moved.set((0.0, 0.0));
                                            if d.phase == Phase::Cancel || mx.hypot(my) <= 4.0 {
                                                return;
                                            }
                                            let os = Outputs { all: all.get_untracked(), draft: s.draft.get_untracked() };
                                            let Some(o) = os.all.iter().find(|o| name(o) == dropped).cloned() else { return };
                                            let (by, _, _) = untrack(fit);
                                            let r = untrack(&rect2);
                                            if let Some(at) = os.placing(&o, r.x + mx / by, r.y + my / by) {
                                                s.draft.set(os.place(&o, at));
                                            }
                                        }
                                    })
                                    .child(
                                        text(n.clone())
                                            .font_size(14.0)
                                            .color(move || if c4() { look().accent_text } else { look().text }),
                                    )
                                    .child(show(first, || kit::caption(tr!("Primary display"))))
                            },
                        )),
                )
            }))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_outputs() -> Vec<Value> {
        vec![
            json!({
                "name": "eDP-1",
                "rect": [0, 0, 1440, 900],
                "scale": 2.0,
                "fixed": true,
                "decided": {"scale": 2.0, "hdr": {"enabled": false, "white": 203}, "primary": true}
            }),
            json!({
                "name": "DP-2",
                "rect": [1440, 0, 3840, 2160],
                "scale": 1.0,
                "fixed": true,
                "decided": {"hdr": {"enabled": false, "white": 203}, "primary": false}
            }),
        ]
    }

    #[test]
    fn place_writes_integer_positions() {
        let outputs = Outputs {
            all: sample_outputs(),
            draft: Map::new(),
        };
        let draft = outputs.place(&outputs.all[1], (1440.0, 0.0));
        for name in ["eDP-1", "DP-2"] {
            let pos = &draft[name]["position"];
            let coords: [i32; 2] =
                serde_json::from_value(pos.clone()).expect("position must deserialize as [i32; 2]");
            assert_eq!(coords, if name == "eDP-1" { [0, 0] } else { [1440, 0] });
        }
    }

    #[test]
    fn the_arrows_move_a_display_round_another() {
        let mut outputs = Outputs {
            all: sample_outputs(),
            draft: Map::new(),
        };
        let mut go = |dx: f64, dy: f64| {
            let at = outputs.nudged(&outputs.all[1], (dx, dy));
            if let Some(at) = at {
                outputs.draft = outputs.place(&outputs.all[1], at);
            }
            at
        };
        // Beside the first, its top in line with that one's.
        assert_eq!(go(1.0, 0.0), None, "nothing is farther right");
        assert_eq!(go(-1.0, 0.0), Some((-3840.0, 0.0)), "to the other side");
        assert_eq!(go(1.0, 0.0).map(|at| at.1), Some(0.0), "and back");
        // Up along it to its corner, over that, and along its top.
        let mut up = 0;
        while go(0.0, -1.0).is_some() {
            up += 1;
            assert!(up < 100, "it comes to an end");
        }
        assert!(up > 0);
        assert!(go(-1.0, 0.0).is_some(), "round the corner");
        let r = |o: &Outputs, i: usize| o.rect(&o.all[i]);
        let (a, b) = (r(&outputs, 0), r(&outputs, 1));
        assert_eq!(b.y + b.h, a.y, "it lies on its top");
    }

    #[test]
    fn rescale_when_placed_writes_integer_positions() {
        let mut all = sample_outputs();
        all[0]["decided"]["position"] = json!([0, 0]);
        all[1]["decided"]["position"] = json!([1440, 0]);
        let outputs = Outputs {
            all,
            draft: Map::new(),
        };
        // Scaling eDP-1 from 2.0 to 1.5 widens it from 1440 to 1920; DP-2 shifts right by 480.
        let draft = outputs.reshape(&outputs.all[0], json!({"scale": 1.5}));
        let edp_pos: [i32; 2] = serde_json::from_value(draft["eDP-1"]["position"].clone())
            .expect("eDP-1 position must deserialize as [i32; 2]");
        let dp_pos: [i32; 2] = serde_json::from_value(draft["DP-2"]["position"].clone())
            .expect("DP-2 position must deserialize as [i32; 2]");
        assert_eq!(edp_pos, [0, 0]);
        assert_eq!(dp_pos, [1920, 0]);
    }

    #[test]
    fn turning_one_on_its_side_moves_those_beside_it() {
        let mut all = sample_outputs();
        all[0]["decided"]["position"] = json!([0, 0]);
        all[1]["decided"]["position"] = json!([1440, 0]);
        let outputs = Outputs {
            all,
            draft: Map::new(),
        };
        // eDP-1 is 1440 wide and 900 high; standing, it is 900 wide.
        let draft = outputs.reshape(&outputs.all[0], json!({"rotation": 90}));
        assert_eq!(draft["eDP-1"]["rotation"], json!(90));
        assert_eq!(draft["DP-2"]["position"], json!([900, 0]));
        let turned = Outputs {
            all: outputs.all.clone(),
            draft,
        };
        let rect = turned.rect(&turned.all[0]);
        assert_eq!((rect.w, rect.h), (900.0, 1440.0));
    }
}
