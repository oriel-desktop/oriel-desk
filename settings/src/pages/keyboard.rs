//! What the keys of the keyboards mean: the layouts of every keyboard, in
//! the order a key turns through them, which key that is, and the
//! keyboards that have layouts of their own. The compositor keeps all of
//! it (`keyboards`, `set-keyboard`), and it holds as soon as it is chosen.
//! What xkb calls each layout is read from its own list, in the session's
//! language where xkeyboard-config has it translated.

use std::collections::HashMap;
use std::rc::Rc;

use oriel_ui::*;
use oriel_ui_lucide::{ARROW_UP, CHEVRON_DOWN, CHEVRON_RIGHT, KEYBOARD, PLUS, X};
use oriel_ui_widgets::*;
use serde_json::{Map, Value, json};

use crate::kit::{self, by, card, icon_button, line, look, section, select_of};
use crate::lang::{Msg, chinese, msg, tr};
use crate::service::{Service, Services};
use crate::system::run;

/// A layout or a variant of one, as xkb names it, with what it is called.
#[derive(Clone, PartialEq)]
struct Candidate {
    layout: String,
    variant: String,
    title: String,
    words: String,
}

/// The layouts xkb has, each with its variants, by what they are called;
/// and every one to choose among.
#[derive(Default, PartialEq)]
struct Xkb {
    titles: HashMap<(String, String), String>,
    candidates: Vec<Candidate>,
}

fn field(item: &str, name: &str) -> String {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    item.find(&open)
        .and_then(|a| {
            let rest = &item[a + open.len()..];
            rest.find(&close).map(|b| rest[..b].to_owned())
        })
        .map(|s| {
            s.replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&amp;", "&")
        })
        .unwrap_or_default()
}

/// xkb's own translation, written out as text by `msgunfmt`.
fn translations() -> HashMap<String, String> {
    let mut out = HashMap::new();
    if !chinese() {
        return out;
    }
    let locale = crate::lang::locale();
    let short = locale.split('_').next().unwrap_or_default().to_owned();
    let said = [locale.as_str(), short.as_str()].iter().find_map(|l| {
        run(&[
            "msgunfmt",
            &format!("/usr/share/locale/{l}/LC_MESSAGES/xkeyboard-config.mo"),
        ])
        .ok()
    });
    let Some(said) = said else { return out };
    let mut id = None;
    for l in said.lines() {
        if let Some(v) = l.strip_prefix("msgid \"") {
            id = Some(v.trim_end_matches('"').to_owned());
        } else if let Some(v) = l.strip_prefix("msgstr \"")
            && let Some(id) = id.take()
        {
            let v = v.trim_end_matches('"');
            if !id.is_empty() && !v.is_empty() {
                out.insert(id, v.to_owned());
            }
        }
    }
    out
}

fn xkb() -> Xkb {
    let text = std::fs::read_to_string("/usr/share/X11/xkb/rules/evdev.xml").unwrap_or_default();
    let tr = translations();
    let mut x = Xkb::default();
    // Each is a `layout` element, with its own `configItem` first and
    // those of its variants after.
    let layouts = text.split("<layoutList>").nth(1).unwrap_or_default();
    let layouts = layouts.split("</layoutList>").next().unwrap_or_default();
    for layout in layouts.split("<layout>").skip(1) {
        let items: Vec<&str> = layout.split("<configItem").skip(1).collect();
        let Some(first) = items.first() else { continue };
        let name = field(first, "name");
        let mut add = |variant: String, description: String| {
            let title = tr
                .get(&description)
                .cloned()
                .unwrap_or_else(|| description.clone());
            x.titles
                .insert((name.clone(), variant.clone()), title.clone());
            x.candidates.push(Candidate {
                words: format!("{title} {description} {name}").to_lowercase(),
                layout: name.clone(),
                variant,
                title,
            });
        };
        add(String::new(), field(first, "description"));
        for item in &items[1..] {
            add(field(item, "name"), field(item, "description"));
        }
    }
    x
}

impl Xkb {
    fn title(&self, layout: &str, variant: &str) -> String {
        self.titles
            .get(&(layout.to_owned(), variant.to_owned()))
            .or_else(|| self.titles.get(&(layout.to_owned(), String::new())))
            .cloned()
            .unwrap_or_else(|| {
                [layout, variant]
                    .iter()
                    .filter(|s| !s.is_empty())
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
    }
}

/// The keys that can turn from one layout to the next, as xkb's options
/// name them; none, and the layouts are turned only from the bar.
const SWITCHES: &[(&str, Msg)] = &[
    ("grp:alt_shift_toggle", msg!("Alt+Shift")),
    ("grp:ctrl_shift_toggle", msg!("Ctrl+Shift")),
    ("grp:caps_toggle", msg!("Caps Lock")),
    ("", msg!("None")),
];

fn split(s: &str) -> Vec<String> {
    s.split(',').map(str::to_owned).collect()
}

/// What the keys mean, as xkb names it, with what else is kept with it.
fn names(device: Option<&Value>, kept: &Value) -> Map<String, Value> {
    let mut out = kept.as_object().cloned().unwrap_or_default();
    let said = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_owned();
    let (layout, variant, options) = match device {
        Some(d) => {
            let n = &d["names"];
            let l = said(n, "layout");
            (
                if l.is_empty() {
                    said(kept, "layout")
                } else {
                    l
                },
                said(n, "variant"),
                said(n, "options"),
            )
        }
        None => (
            said(kept, "layout"),
            said(kept, "variant"),
            said(kept, "options"),
        ),
    };
    out.insert(
        "layout".into(),
        if layout.is_empty() {
            "us".into()
        } else {
            layout.into()
        },
    );
    out.insert("variant".into(), variant.into());
    out.insert("options".into(), options.into());
    out
}

/// What is kept of one keyboard, or of all, taken apart: its layouts in
/// order, each with its variant, and xkb's options.
#[derive(Clone, PartialEq)]
struct Kept {
    names: Map<String, Value>,
    rows: Vec<(String, String)>,
    options: Vec<String>,
}

impl Kept {
    fn of(names: Map<String, Value>) -> Kept {
        let said = |k: &str| names.get(k).and_then(Value::as_str).unwrap_or_default();
        let variants = split(said("variant"));
        let rows = split(said("layout"))
            .into_iter()
            .enumerate()
            .map(|(i, l)| (l, variants.get(i).cloned().unwrap_or_default()))
            .collect();
        let options = said("options")
            .split(',')
            .filter(|o| !o.is_empty())
            .map(str::to_owned)
            .collect();
        Kept {
            rows,
            options,
            names,
        }
    }

    /// The option that says which key turns from one layout to the next.
    fn turning(&self) -> String {
        self.options
            .iter()
            .find(|o| o.starts_with("grp:"))
            .cloned()
            .unwrap_or_default()
    }

    /// It written as xkb names it, to be kept. With one layout there is
    /// nothing to turn to, and a key that turns would only be taken from
    /// the shortcuts it is part of.
    fn written(mut self) -> Map<String, Value> {
        if self.rows.len() < 2 {
            self.options.retain(|o| !o.starts_with("grp:"));
        }
        let join = |of: fn(&(String, String)) -> &str| {
            self.rows.iter().map(of).collect::<Vec<_>>().join(",")
        };
        let variant = if self.rows.iter().any(|r| !r.1.is_empty()) {
            join(|r| &r.1)
        } else {
            String::new()
        };
        let layout = join(|r| &r.0);
        self.names.insert("layout".into(), layout.into());
        self.names.insert("variant".into(), variant.into());
        self.names
            .insert("options".into(), self.options.join(",").into());
        self.names
    }
}

/// The layouts of one keyboard, or of all, as a section: a row each, with
/// a way to put it first and to take it away, and one to add another; and
/// in a card of its own the key that turns from one to the next. It stays
/// as it is while what is `kept` changes, its rows coming and going.
fn editor(
    title: String,
    desc: Option<Msg>,
    kept: Memo<Kept>,
    known: Signal<Rc<Xkb>>,
    chose: Rc<dyn Fn(Map<String, Value>)>,
) -> El<kind::Div> {
    // Keeps what `f` makes of what is kept now.
    let write = move |f: &dyn Fn(&mut Kept)| {
        let mut now = kept.get_untracked();
        f(&mut now);
        chose(now.written())
    };
    let write = Rc::new(write);
    let adding = signal(false);
    let adder_row = NodeRef::new();
    let query = signal(String::new());

    let rows = for_each(
        move || kept.with(|k| k.rows.clone()),
        |row: &(String, String)| row.clone(),
        {
            let write = write.clone();
            move |row: (String, String)| {
                let (up, gone) = (write.clone(), write.clone());
                let (r1, r2, r3, r4) = (row.clone(), row.clone(), row.clone(), row);
                let first = memo(move || kept.with(|k| k.rows.first() == Some(&r1)));
                line(move || known.with(|x| x.title(&r2.0, &r2.1)))
                    .icon(KEYBOARD)
                    .desc(move || if first.get() { tr!("Used first") } else { "" }.to_owned())
                    .trailing(
                        // Still there for the first, so that nothing else
                        // comes under the key that moved it up.
                        icon_button(ARROW_UP, msg!("Move up"), move || {
                            up(&|k| {
                                if let Some(i) = k.rows.iter().position(|r| *r == r3)
                                    && i > 0
                                {
                                    k.rows.swap(i - 1, i);
                                }
                            })
                        })
                        .disabled(move || first.get())
                        .opacity(move || if first.get() { 0.35 } else { 1.0 }),
                    )
                    .trailing(show(
                        move || kept.with(|k| k.rows.len() > 1),
                        move || {
                            let (gone, row) = (gone.clone(), r4.clone());
                            icon_button(X, msg!("Remove"), move || {
                                gone(&|k| {
                                    if let Some(i) = k.rows.iter().position(|r| *r == row) {
                                        k.rows.remove(i);
                                    }
                                })
                            })
                        },
                    ))
                    .el()
            }
        },
    );

    // xkb turns through no more than four.
    let full = move || kept.with(|k| k.rows.len() >= 4);
    let add = {
        let write = write.clone();
        move |cand: &Candidate| {
            adding.set(false);
            adder_row.focus();
            write(&|k| {
                k.rows.push((cand.layout.clone(), cand.variant.clone()));
                // A second layout needs a way to turn to it: Caps Lock,
                // which is part of no shortcut.
                if k.turning().is_empty() && k.rows.len() >= 2 {
                    k.options.push("grp:caps_toggle".into());
                }
            })
        }
    };
    let found = memo(move || {
        let words = query.get().trim().to_lowercase();
        let rank = |c: &Candidate| {
            (if c.layout == words { 0 } else { 2 }) + usize::from(!c.variant.is_empty())
        };
        let rows = kept.with(|k| k.rows.clone());
        let mut all: Vec<Candidate> = known.with(|x| {
            x.candidates
                .iter()
                .filter(|c| {
                    !rows.iter().any(|r| r.0 == c.layout && r.1 == c.variant)
                        && c.words.contains(&words)
                })
                .cloned()
                .collect()
        });
        all.sort_by_key(rank);
        all.truncate(60);
        all
    });
    let picker = move || {
        let add2 = add.clone();
        let add = add.clone();
        col()
            .gap(8.0)
            .child(
                text_field(query)
                    .autofocus()
                    .placeholder(tr!("Search layouts"))
                    .on_change(move |v| query.set(v))
                    .on_submit(move || {
                        if let Some(c) = found.get_untracked().first() {
                            add2(c)
                        }
                    })
                    .el(),
            )
            .child(
                scroll()
                    .h(264.0)
                    .focus_group(FocusGroup::vertical())
                    .child(col().child(for_each(
                        move || found.get(),
                        |c: &Candidate| format!("{}({})", c.layout, c.variant),
                        move |cand| {
                            let add = add.clone();
                            let title = cand.title.clone();
                            div()
                                .padding(Edges::from((8.0, 8.0)))
                                .radius(6.0)
                                .hover(|l| l.background(look().hover))
                                .on_click(move |_| add(&cand))
                                .child(text(title).font_size(14.0))
                        },
                    ))),
            )
    };
    let adder = line(tr!("Add a layout"))
        .icon(PLUS)
        .desc(move || if full() { tr!("Four at most") } else { "" }.to_owned())
        .disabled(full)
        .on_click(move || adding.update(|a| *a = !*a))
        .trailing(dynamic(move || {
            icon_glyph(if adding.get() {
                CHEVRON_DOWN
            } else {
                CHEVRON_RIGHT
            })
        }))
        .known_by(adder_row)
        .on_close(move || adding.set(false))
        .below_when(move || adding.get(), move || picker().any());

    section(title)
        .children(desc.map(|d| kit::note(d.text())))
        .child(card().child(rows).child(adder))
        .child(show(
            move || kept.with(|k| k.rows.len() > 1),
            move || {
                let write = write.clone();
                let turning = move || kept.with(Kept::turning);
                card().child(line(tr!("Keys to switch layouts")).trailing(select_of(
                    move || {
                        let mut all: Vec<(String, String)> = SWITCHES
                            .iter()
                            .map(|(v, n)| (v.to_string(), n.text().to_owned()))
                            .collect();
                        // One chosen some other way is among them.
                        let now = turning();
                        if !SWITCHES.iter().any(|(v, _)| *v == now) {
                            let name = now.trim_start_matches("grp:").to_owned();
                            all.insert(0, (now, name));
                        }
                        all
                    },
                    turning,
                    move |v: String| {
                        write(&|k| {
                            let old = k.turning();
                            k.options.retain(|o| *o != old);
                            if !v.is_empty() {
                                k.options.push(v.clone());
                            }
                        })
                    },
                )))
            },
        ))
}

fn icon_glyph(g: oriel_ui_lucide::Icon) -> El<kind::Image> {
    oriel_ui_lucide::icon(g)
        .size(16.0, 16.0)
        .tint(by(|l| l.text2))
}

fn name_of(d: &Value) -> String {
    d["name"].as_str().unwrap_or_default().to_owned()
}

/// The keyboards there are, as the compositor tells of them.
fn plugged(told: &Value) -> Vec<Value> {
    match told["devices"].as_array() {
        Some(d) if !d.is_empty() => d.clone(),
        _ => vec![told["current"].clone()],
    }
}

/// Those to type on: those typed on, and those with layouts of their own;
/// a mouse's buttons never type.
fn keyboards(told: &Value) -> Vec<Value> {
    let mut all = plugged(told);
    all.retain(|d| d["typed"] != false || d["own"] == true);
    all
}

/// What every keyboard means that has no layouts of its own.
fn for_all(told: &Value) -> Map<String, Value> {
    let all = plugged(told);
    names(all.iter().find(|d| d["own"] != true), &told["all"])
}

pub fn page(s: Services) -> El {
    let known = signal(Rc::new(Xkb::default()));
    background(xkb, move |x| known.set(Rc::new(x)));
    let told = memo(move || {
        s.compositor
            .with(|c| c.as_ref().map(|c| c.keyboards.clone()))
    });
    div()
        .child(choose(
            move || told.with(Option::is_some),
            move |there| {
                if there {
                    sections(s, known, memo(move || told.get().unwrap_or_default())).any()
                } else {
                    kit::notice(
                        tr!("The compositor did not answer"),
                        tr!("It may not be oriel, or too old a one"),
                    )
                    .any()
                }
            },
        ))
        .any()
}

fn sections(s: Services, known: Signal<Rc<Xkb>>, told: Memo<Value>) -> El<kind::Div> {
    let keep = move |name: Option<String>, layouts: Value| {
        let mut request = json!({"do": "set-keyboard", "layouts": layouts});
        if let Some(name) = name {
            request["keyboard"] = name.into();
        }
        s.tell(Service::Compositor, request);
    };
    let typing = memo(move || told.with(keyboards));
    let several = move || typing.with(|k| k.len() > 1);
    let any_own = move || typing.with(|k| k.iter().any(|k| k["own"] == true));
    kit::page()
        .child(editor(
            tr!("Layouts").to_owned(),
            Some(msg!("The first is used unless you switch to another")),
            memo(move || Kept::of(told.with(for_all))),
            known,
            Rc::new(move |n| keep(None, Value::Object(n))),
        ))
        .child(show(
            move || told.with(|t| plugged(t).len() > 1),
            move || {
                section(tr!("Each keyboard"))
                    .child(kit::note(move || {
                        if several() {
                            tr!("Turn one on to give it layouts of its own. A keyboard just plugged in shows here once a letter is typed on it")
                        } else {
                            tr!("Plug in another keyboard and type a letter on it to give it layouts of its own")
                        }
                        .to_owned()
                    }))
                    .child(show(
                        move || several() || any_own(),
                        move || {
                            card().child(for_each(
                                move || typing.with(|k| k.iter().map(name_of).collect::<Vec<_>>()),
                                String::clone,
                                move |name| {
                                    let title = name.replace('-', " ");
                                    let mine = name.clone();
                                    let own = memo(move || {
                                        typing.with(|k| {
                                            k.iter().any(|k| name_of(k) == mine && k["own"] == true)
                                        })
                                    });
                                    line(title)
                                        .desc(move || {
                                            if own.get() {
                                                tr!("Layouts of its own, below")
                                            } else {
                                                tr!("The same as all the others")
                                            }.to_owned()
                                        })
                                        .trailing(switch(move || own.get()).on_change(move |on| {
                                            let all = told.with_untracked(for_all);
                                            keep(Some(name.clone()), if on { Value::Object(all) } else { Value::Null })
                                        }))
                                        .el()
                                },
                            ))
                        },
                    ))
            },
        ))
        .child(for_each(
            move || {
                typing.with(|k| {
                    let own = k.iter().filter(|k| k["own"] == true);
                    own.map(name_of).collect::<Vec<_>>()
                })
            },
            String::clone,
            move |name| {
                let mine = name.clone();
                let kept = memo(move || {
                    let device = typing.with(|k| k.iter().find(|k| name_of(k) == mine).cloned());
                    Kept::of(told.with(|t| names(device.as_ref(), &t["own"][&mine])))
                });
                editor(
                    name.replace('-', " "),
                    None,
                    kept,
                    known,
                    Rc::new(move |names| keep(Some(name.clone()), Value::Object(names))),
                )
            },
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(layout: &str, variant: &str, options: &str) -> Kept {
        let names = json!({"layout": layout, "variant": variant, "options": options, "model": "m"});
        Kept::of(names.as_object().unwrap().clone())
    }

    #[test]
    fn what_is_kept_is_written_as_it_was() {
        let k = kept("us,de", ",nodeadkeys", "ctrl:nocaps,grp:caps_toggle");
        assert_eq!(k.rows[1], ("de".to_owned(), "nodeadkeys".to_owned()));
        assert_eq!(k.turning(), "grp:caps_toggle");
        let names = k.names.clone();
        assert_eq!(k.written(), names);
    }

    #[test]
    fn one_layout_has_no_key_that_turns() {
        let mut k = kept("us,de", "", "grp:caps_toggle,ctrl:nocaps");
        k.rows.remove(0);
        let names = k.written();
        assert_eq!(names["layout"], "de");
        assert_eq!(names["variant"], "");
        assert_eq!(names["options"], "ctrl:nocaps");
        assert_eq!(names["model"], "m", "what else is kept stays");
    }
}
