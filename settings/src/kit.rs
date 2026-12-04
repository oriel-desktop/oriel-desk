//! How the window looks: a sidebar a shade darker than the page, cards
//! on the page with thin lines between their rows, and the accent kept for
//! what is on or chosen. The colours are worked out from the theme's, so
//! that light and dark hold here too; the sizes are the design's own.
//!
//! A page is groups (`section`), each a small title, maybe a sentence
//! more, and one card or two (`card`) of rows (`Line`): what a setting
//! is, a sentence more under it, and at the end what sets it.

use oriel_ui::*;
use oriel_ui_lucide::{CHEVRON_RIGHT, Icon, icon};
use oriel_ui_widgets::*;

use crate::lang::{Msg, tr};

/// The colours of the design, worked out from the theme's.
#[derive(Clone, Copy)]
pub struct Look {
    pub page: Color,
    pub sidebar: Color,
    pub card: Color,
    pub hover: Color,
    pub pressed: Color,
    /// The groove of a few choices side by side, and the one chosen in it.
    pub track: Color,
    pub thumb: Color,
    /// Lines that only group, and the edges of what can be used.
    pub border: Color,
    pub control: Color,
    pub text: Color,
    pub text2: Color,
    pub text3: Color,
    pub accent: Color,
    /// The page that is open, in the sidebar: a tint, not the accent.
    pub accent_subtle: Color,
    pub accent_text: Color,
    pub danger: Color,
}

impl Look {
    pub fn of(t: &Theme) -> Look {
        let dark = t.dark;
        let page = t.surface;
        let card = t.card();
        Look {
            page,
            sidebar: t.sidebar(),
            card,
            hover: t.text.alpha(0.06),
            pressed: t.text.alpha(0.1),
            track: if dark {
                page.mix(Color::BLACK, 0.12)
            } else {
                card.mix(t.text, 0.045)
            },
            thumb: if dark {
                page.mix(t.text, 0.2)
            } else {
                Color::WHITE
            },
            border: t.border(),
            control: card.mix(t.text, 0.5),
            text: t.text,
            text2: t.text_dim,
            text3: t.text_faint,
            accent: t.accent,
            accent_subtle: t.accent_subtle(),
            accent_text: t.accent_label(),
            danger: t.danger,
        }
    }
}

/// A closure of something of the look, followed, as `from_theme` is.
pub fn by<T: 'static>(f: impl Fn(&Look) -> T + Copy + 'static) -> impl Fn() -> T + Copy + 'static {
    let theme = theme();
    move || theme.with(|t| f(&Look::of(t)))
}

/// The look as it is now, followed where it is read.
pub fn look() -> Look {
    theme().with(Look::of)
}

/// Weights of text.
pub const MEDIUM: u16 = 500;
pub const SEMIBOLD: u16 = 600;

/// How tall a row of a card is at least.
pub const ROW: f32 = 56.0;
/// Between one group of a page and the next.
pub const SECTION_GAP: f32 = 28.0;
/// How wide the column of a page is at most.
pub const COLUMN: f32 = 760.0;

/// The kinds of text there are.
pub fn page_title(words: impl IntoValue<String>) -> El<kind::Text> {
    text(words).font_size(22.0).font_weight(SEMIBOLD)
}

pub fn row_desc(words: impl IntoValue<String>) -> El<kind::Text> {
    text(words).font_size(13.0).color(by(|l| l.text2))
}

pub fn caption(words: impl IntoValue<String>) -> El<kind::Text> {
    text(words).font_size(12.0).color(by(|l| l.text3))
}

/// A group of a page: its title (none if empty), and under it what is
/// given as children: a `note`, then cards.
pub fn section(title: impl IntoValue<String>) -> El<kind::Div> {
    let title = title.into_value();
    let shown = match &title {
        Value::Static(s) => !s.is_empty(),
        Value::Dynamic(_) => true,
    };
    let s = col().gap(8.0);
    if !shown {
        return s;
    }
    s.child(
        text(title)
            .font_size(13.0)
            .font_weight(SEMIBOLD)
            .color(by(|l| l.text2))
            .margin(Edges::new(0.0, 4.0, 0.0, 4.0)),
    )
}

/// A sentence more about a group, under its title.
pub fn note(words: impl IntoValue<String>) -> El<kind::Text> {
    row_desc(words).margin(Edges::new(0.0, 4.0, 4.0, 4.0))
}

/// A card: rows one under another, a thin line between each and the
/// next. Each row draws the line above itself; the one above the first is
/// pushed under the card's border, where it is cut off.
pub fn card() -> El<kind::Div> {
    col()
        .radius(12.0)
        .clip()
        .background(by(|l| l.card))
        .border(1.0, by(|l| l.border))
        .padding(Edges::new(-1.0, 0.0, 0.0, 0.0))
}

/// One row of a card: what it is, a sentence more under that, and at its
/// end what sets it. Built up and then given to a card.
pub struct Line {
    lead: Option<El>,
    title: El<kind::Text>,
    desc: Option<El>,
    trailing: Vec<El>,
    below: Option<El>,
    /// Whether what is under it shows, if that changes.
    below_shown: Option<Box<dyn Fn() -> bool>>,
    sub: bool,
    link: Option<El<kind::Text>>,
    on_click: Option<Box<dyn Fn()>>,
    on_key: Option<Box<dyn Fn(&Key) -> bool>>,
    /// What closes what is under it.
    on_close: Option<Box<dyn Fn()>>,
    me: NodeRef<kind::Div>,
    focused: bool,
    /// Whether it is the one chosen, of a few.
    chosen: Option<Box<dyn Fn() -> bool>>,
    disabled: Option<Value<bool>>,
}

pub fn line(title: impl IntoValue<String>) -> Line {
    Line {
        lead: None,
        title: text(title).font_size(14.0).font_weight(MEDIUM),
        desc: None,
        trailing: Vec::new(),
        below: None,
        below_shown: None,
        sub: false,
        link: None,
        on_click: None,
        on_key: None,
        on_close: None,
        me: NodeRef::new(),
        focused: false,
        chosen: None,
        disabled: None,
    }
}

impl Line {
    /// The sentence under its title; nothing shows while it is empty.
    pub fn desc(self, words: impl IntoValue<String>) -> Self {
        self.desc_colored(words, by(|l| l.text2))
    }

    /// The same in a colour of its own (an error, something pending).
    pub fn desc_colored(
        mut self,
        words: impl IntoValue<String>,
        color: impl IntoValue<Color> + 'static,
    ) -> Self {
        self.desc = match words.into_value() {
            Value::Static(w) if w.is_empty() => None,
            Value::Static(w) => Some(text(w).font_size(13.0).color(color).any()),
            Value::Dynamic(f) => {
                let words = memo(f);
                let color = std::cell::Cell::new(Some(color));
                Some(
                    show(
                        move || words.with(|w| !w.is_empty()),
                        move || {
                            let t = text(words).font_size(13.0);
                            match color.take() {
                                Some(c) => t.color(c),
                                None => t.color(by(|l| l.text2)),
                            }
                        },
                    )
                    .el()
                    .any(),
                )
            }
        };
        self
    }

    pub fn icon(self, glyph: Icon) -> Self {
        self.icon_by(move || glyph)
    }

    /// An icon that changes: a signal's strength.
    pub fn icon_by(mut self, glyph: impl Fn() -> Icon + 'static) -> Self {
        let glyph = memo(glyph);
        let el = dynamic(move || icon(glyph.get()).size(20.0, 20.0).tint(by(|l| l.text2)));
        self.lead = Some(div().size(20.0, 20.0).no_shrink().child(el).any());
        self
    }

    /// Something else before it: an application's icon.
    pub fn lead(mut self, el: impl View) -> Self {
        self.lead = Some(el.el().any());
        self
    }

    /// What sets it, at its end.
    pub fn trailing(mut self, el: impl View) -> Self {
        self.trailing.push(el.el().any());
        self
    }

    /// Something across the whole row under it: a slider, a form.
    pub fn below(mut self, el: impl View) -> Self {
        self.below = Some(el.el().any());
        self
    }

    /// The same, only while `when` holds: a password asked for in the row.
    pub fn below_when(
        mut self,
        when: impl Fn() -> bool + 'static,
        el: impl Fn() -> El + 'static,
    ) -> Self {
        let when = std::rc::Rc::new(when);
        let w = when.clone();
        self.below = Some(show(move || w(), el).el().any());
        self.below_shown = Some(Box::new(move || when()));
        self
    }

    /// Set in under the row above, which it depends on.
    pub fn sub(mut self) -> Self {
        self.sub = true;
        self
    }

    /// Pressed as a whole, going somewhere, with what is there now
    /// before the arrow.
    pub fn link(mut self, now: impl IntoValue<String>, f: impl Fn() + 'static) -> Self {
        self.link = Some(text(now).font_size(13.0).color(by(|l| l.text2)));
        self.on_click = Some(Box::new(f));
        self
    }

    /// Pressed as a whole, going nowhere.
    pub fn on_click(mut self, f: impl Fn() + 'static) -> Self {
        self.on_click = Some(Box::new(f));
        self
    }

    /// One of a few choices, in a card that is a `choices`: before it the
    /// round mark of whether it is the one chosen, which Tab comes to.
    pub fn choice(self, on: impl Fn() -> bool + Clone + 'static) -> Self {
        let mut l = self.lead(radio_dot(on.clone()));
        l.chosen = Some(Box::new(on));
        l
    }

    /// Asked of the keys while it is focused, before they go from it.
    pub fn on_key(mut self, f: impl Fn(&Key) -> bool + 'static) -> Self {
        self.on_key = Some(Box::new(f));
        self
    }

    /// Has what is under it closed with Escape: `f` closes it, and the row,
    /// if it is pressed as a whole, has the focus again.
    pub fn on_close(mut self, f: impl Fn() + 'static) -> Self {
        self.on_close = Some(Box::new(f));
        self
    }

    /// Has the focus as it is first shown: come back to from its page.
    pub fn autofocus(self) -> Self {
        Line {
            focused: true,
            ..self
        }
    }

    /// Known by `me`, for the focus to be sent to it.
    pub fn known_by(mut self, me: NodeRef<kind::Div>) -> Self {
        self.me = me;
        self
    }

    /// Turned off: faint, and nothing of it can be used.
    pub fn disabled(mut self, off: impl IntoValue<bool>) -> Self {
        self.disabled = Some(off.into_value());
        self
    }
}

impl View for Line {
    type Kind = kind::Div;

    fn el(self) -> El<kind::Div> {
        let inset = if self.sub {
            44.0
        } else if self.lead.is_some() {
            52.0
        } else {
            16.0
        };
        let words = col().grow().min_w(0.0).gap(2.0).child(self.title);
        let words = match self.desc {
            Some(desc) => words.child(desc),
            None => words,
        };
        let me = self.me;
        let pressed = self.on_click.is_some();
        let mut top = row()
            .node_ref(me)
            .items_center()
            .gap(12.0)
            .min_h(ROW)
            .padding(Edges::new(
                12.0,
                16.0,
                12.0,
                if self.sub { 44.0 } else { 16.0 },
            ));
        if let Some(lead) = self.lead {
            top = top.child(lead);
        }
        top = top.child(words);
        let ends = !self.trailing.is_empty() || self.link.is_some();
        if ends {
            let mut end = row().items_center().gap(8.0).no_shrink();
            for t in self.trailing {
                end = end.child(t);
            }
            if let Some(now) = self.link {
                end = end
                    .child(now)
                    .child(icon(CHEVRON_RIGHT).size(16.0, 16.0).tint(by(|l| l.text3)));
            }
            top = top.child(end);
        }
        let mut all = col().child(
            div()
                .h(1.0)
                .margin(Edges::new(0.0, 0.0, 0.0, inset))
                .background(by(|l| l.border)),
        );
        if let Some(click) = self.on_click {
            top = top
                .hover(|l| l.background(look().hover))
                .active(|l| l.background(look().pressed))
                .on_click(move |_| click());
        }
        if self.focused {
            top = top.autofocus();
        }
        if let Some(key) = self.on_key {
            top = top.on_key(key);
        }
        if let Some(chosen) = self.chosen {
            top = top.focus_default(chosen);
        }
        all = all.child(top);
        if let Some(below) = self.below {
            let pad = Edges::new(0.0, 16.0, 12.0, inset);
            let under = match self.below_shown {
                Some(shown) => div().padding(move || if shown() { pad } else { Edges::all(0.0) }),
                None => div().padding(pad),
            };
            let under = match self.on_close {
                Some(close) => under.on_key(move |k| {
                    let escape = k.is(Keysym::Escape);
                    if escape {
                        close();
                        if pressed {
                            me.focus();
                        }
                    }
                    escape
                }),
                None => under,
            };
            all = all.child(under.child(below));
        }
        if let Some(off) = self.disabled {
            let off = std::rc::Rc::new(off);
            let get = move || match &*off {
                Value::Static(b) => *b,
                Value::Dynamic(f) => f(),
            };
            let get2 = get.clone();
            all = all
                .disabled(get)
                .opacity(move || if get2() { 0.45 } else { 1.0 });
        }
        all
    }
}

/// A card of rows of which one is chosen: one stop for Tab, gone through
/// with Up and Down.
pub fn choices() -> El<kind::Div> {
    card().focus_group(FocusGroup::vertical())
}

/// The round mark of one of a few choices, filled when chosen.
fn radio_dot(on: impl Fn() -> bool + Clone + 'static) -> El<kind::Div> {
    let on2 = on.clone();
    div().size(18.0, 18.0).no_shrink().radius(9.0).border(
        move || if on() { 5.0 } else { 1.5 },
        move || {
            let l = look();
            if on2() { l.accent } else { l.control }
        },
    )
}

/// Which of `n` choices a key goes to from the one at `i`, `back` and
/// `on` being the arrows they are gone through with. Choices that take
/// hold as the arrows come to them are chosen where the key is seen, not
/// where the focus arrives, which it also does by itself, when what had
/// it is gone.
pub fn step(k: &Key, (back, on): (Keysym, Keysym), i: usize, n: usize) -> Option<usize> {
    let to = if k.is(back) {
        i.checked_sub(1)?
    } else if k.is(on) {
        i + 1
    } else if k.is(Keysym::Home) {
        0
    } else if k.is(Keysym::End) {
        n.checked_sub(1)?
    } else {
        return None;
    };
    (to != i && to < n).then_some(to)
}

/// The arrows that go through what is side by side, and one under another.
pub const ACROSS: (Keysym, Keysym) = (Keysym::Left, Keysym::Right);
pub const DOWN: (Keysym, Keysym) = (Keysym::Up, Keysym::Down);

/// A menu of a list that changes, made again when it does.
pub fn select_of<T: Clone + PartialEq + 'static>(
    options: impl Fn() -> Vec<(T, String)> + 'static,
    now: impl Fn() -> T + 'static,
    chose: impl Fn(T) + 'static,
) -> El {
    let chose = std::rc::Rc::new(chose);
    let now = std::rc::Rc::new(now);
    let options = memo(options);
    div()
        .min_w(160.0)
        .child(dynamic(move || {
            let chose = chose.clone();
            let now = now.clone();
            select(options.get(), move || now())
                .on_change(move |v| chose(v))
                .el()
        }))
        .any()
}

/// A few choices side by side in a groove, the chosen one raised; the
/// arrows choose as they go through them.
pub fn segmented<T: Clone + PartialEq + 'static>(
    options: Vec<(T, String)>,
    now: impl Fn() -> T + Copy + 'static,
    chose: impl Fn(T) + Copy + 'static,
) -> El<kind::Div> {
    let values: std::rc::Rc<[T]> = options.iter().map(|(v, _)| v.clone()).collect();
    row()
        .padding(2.0)
        .gap(2.0)
        .radius(8.0)
        .background(by(|l| l.track))
        .focus_group(FocusGroup::horizontal())
        .children(
            options
                .into_iter()
                .enumerate()
                .map(move |(i, (value, name))| {
                    let mine = std::rc::Rc::new(value.clone());
                    let on = move || now() == *mine;
                    let (on2, on3) = (on.clone(), on.clone());
                    let values = values.clone();
                    div()
                        .padding(Edges::from((5.0, 14.0)))
                        .radius(6.0)
                        .background(move || {
                            if on() {
                                look().thumb
                            } else {
                                Color::TRANSPARENT
                            }
                        })
                        .shadow(move || {
                            if on2() {
                                Shadow::new(0.0, 1.0, 2.0, Color::BLACK.alpha(0.15))
                            } else {
                                Shadow::new(0.0, 0.0, 0.0, Color::TRANSPARENT)
                            }
                        })
                        .hover(|l| l.background(look().hover))
                        .focus_default(on3)
                        .on_key(move |k| {
                            if let Some(to) = step(k, ACROSS, i, values.len()) {
                                chose(values[to].clone());
                            }
                            // The focus goes there by itself.
                            false
                        })
                        .on_click(move |_| chose(value.clone()))
                        .child(text(name).font_size(13.0).font_weight(MEDIUM))
                }),
        )
}

/// A row with a slider across it, under its title, between two words.
pub fn slider_line(
    title: impl IntoValue<String>,
    desc: impl IntoValue<String>,
    (low, high): (Msg, Msg),
    range: (f32, f32),
    value: impl Fn() -> f32 + 'static,
    moved: impl Fn(f32) + 'static,
) -> Line {
    line(title).desc(desc).below(
        row()
            .items_center()
            .gap(12.0)
            .child(caption(low.text()))
            .child(
                slider(value)
                    .range(range.0, range.1)
                    .on_change(moved)
                    .el()
                    .grow(),
            )
            .child(caption(high.text())),
    )
}

/// A fact: what it is called and what it is, side by side.
pub fn fact(name: impl IntoValue<String>, value: impl IntoValue<String>) -> Line {
    line(name).trailing(
        text(value)
            .font_size(14.0)
            .color(by(|l| l.text2))
            .selectable(),
    )
}

/// A small button with an icon only.
pub fn icon_button(glyph: Icon, tip: Msg, on: impl Fn() + 'static) -> El<kind::Div> {
    div()
        .size(32.0, 32.0)
        .center()
        .radius(6.0)
        .hover(|l| l.background(look().hover))
        .active(|l| l.background(look().pressed))
        .tooltip(tip.text())
        .on_click(move |_| on())
        .child(icon(glyph).size(16.0, 16.0).symbolic())
}

/// The way back from the page that shows, if it is a page of another:
/// what Escape and Alt+Left do (the window's own keys, `main`).
#[derive(Clone, Copy)]
pub struct Back(pub Signal<Option<Way>>);

#[derive(Clone)]
pub struct Way {
    pub go: std::rc::Rc<dyn Fn()>,
    /// It has fields typed in, which Escape first leaves: what is typed is
    /// not to be lost with one press.
    pub form: bool,
}

/// The steps from a page down to a page of it, each with the way there.
pub type Steps = Vec<(String, Option<Box<dyn Fn()>>)>;

/// The way back from a page of a page: each step but the last pressed
/// goes back to it. The nearest of them has the focus as the page opens,
/// rather than whatever came where the row that opened it was, and is
/// where Escape goes.
pub fn crumbs(steps: Steps) -> El<kind::Div> {
    way_back(steps, false)
}

/// The same of a page with fields to type in.
pub fn form_crumbs(steps: Steps) -> El<kind::Div> {
    way_back(steps, true)
}

fn way_back(steps: Steps, form: bool) -> El<kind::Div> {
    let mut r = row().items_center().gap(6.0);
    let n = steps.len();
    for (i, (name, back)) in steps.into_iter().enumerate() {
        if i > 0 {
            r = r.child(icon(CHEVRON_RIGHT).size(16.0, 16.0).tint(by(|l| l.text3)));
        }
        let last = i + 1 == n;
        let t = text(name)
            .font_size(if last { 22.0 } else { 18.0 })
            .font_weight(SEMIBOLD);
        r = match back {
            Some(back) if !last => {
                let back: std::rc::Rc<dyn Fn()> = back.into();
                let go = back.clone();
                let step = div()
                    .radius(6.0)
                    .padding(Edges::from((2.0, 4.0)))
                    .hover(|l| l.background(look().hover))
                    .on_click(move |_| go())
                    .child(t.color(by(|l| l.text2)));
                let nearest = i + 2 == n;
                if nearest && let Some(Back(way)) = use_context::<Back>() {
                    way.set(Some(Way { go: back, form }));
                    on_cleanup(move || way.set(None));
                }
                r.child(if nearest { step.autofocus() } else { step })
            }
            _ => r.child(t),
        };
    }
    r
}

/// A card of one row that says what is missing, or what to wait for.
pub fn notice(title: impl IntoValue<String>, desc: impl IntoValue<String>) -> El<kind::Div> {
    card().child(line(title).desc(desc))
}

/// A page's groups one under another.
pub fn page() -> El<kind::Div> {
    col().gap(SECTION_GAP)
}

/// A button that asks first, in its place: pressed, it turns into the
/// question and the two answers.
pub fn confirm_button(
    label: Msg,
    question: Msg,
    yes: Msg,
    danger: bool,
    done: impl Fn() + Copy + 'static,
) -> El<kind::Div> {
    let asking = signal(false);
    let escape = move |k: &Key| {
        let take = k.is(Keysym::Escape) && asking.get_untracked();
        if take {
            asking.set(false);
        }
        take
    };
    div().on_key(escape).child(choose(
        move || asking.get(),
        move |ask| {
            if ask {
                row()
                    .items_center()
                    .gap(8.0)
                    .child(text(question.text()).font_size(13.0))
                    .child(button(tr!("Cancel")).on_click(move || asking.set(false)))
                    .child({
                        let b = button(yes.text()).on_click(move || {
                            asking.set(false);
                            done();
                        });
                        if danger { b.danger() } else { b.primary() }
                    })
                    .any()
            } else {
                let b = button(label.text()).on_click(move || asking.set(true));
                if danger { b.danger() } else { b }.el().any()
            }
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::msg;
    use oriel_ui::{Mods, Session, Shot};

    const ABC: [&str; 3] = ["a", "b", "c"];

    #[test]
    fn the_arrows_choose_in_a_segmented() {
        let now = signal("b".to_owned());
        let options = ABC.map(|v| (v.to_owned(), v.to_owned())).to_vec();
        let mut s = Session::new(Shot::new(300.0, 60.0), move || {
            segmented(options, move || now.get(), move |v| now.set(v))
        })
        .unwrap();
        let mut key = |k| s.key(k, Mods::default());
        key(Keysym::Tab);
        key(Keysym::Right);
        assert_eq!(now.get(), "c", "from the one chosen, where Tab came to");
        key(Keysym::Right);
        assert_eq!(now.get(), "c", "it does not go round");
        key(Keysym::Home);
        assert_eq!(now.get(), "a");
        key(Keysym::Down);
        assert_eq!(now.get(), "a", "only across");
    }

    #[test]
    fn a_choice_gone_chooses_no_other() {
        let now = signal("c".to_owned());
        let n = signal(3usize);
        let mut s = Session::new(Shot::new(300.0, 60.0), move || {
            div().child(dynamic(move || {
                let options = ABC[..n.get()]
                    .iter()
                    .map(|v| (v.to_string(), v.to_string()));
                segmented(options.collect(), move || now.get(), move |v| now.set(v))
            }))
        })
        .unwrap();
        s.key(Keysym::Tab, Mods::default());
        n.set(2);
        s.advance(std::time::Duration::from_millis(16));
        assert_eq!(now.get(), "c");
        s.key(Keysym::Return, Mods::default());
        assert_eq!(now.get(), "a", "though the focus is on another, for Enter");
    }

    #[test]
    fn tab_comes_to_the_row_chosen_and_the_arrows_go_on_from_it() {
        let pressed = signal(Vec::new());
        let mut s = Session::new(Shot::new(300.0, 300.0), move || {
            choices().children(ABC.map(|v| {
                line(v)
                    .choice(move || v == "b")
                    .on_click(move || pressed.update(|p| p.push(v)))
                    .el()
            }))
        })
        .unwrap();
        let mut key = |k| s.key(k, Mods::default());
        key(Keysym::Tab);
        key(Keysym::Return);
        key(Keysym::Down);
        key(Keysym::Return);
        key(Keysym::Tab);
        assert_eq!(pressed.get(), ["b", "c"], "the arrows only go to it");
    }

    #[test]
    fn steps_stay_among_the_choices() {
        let key = |sym| Key {
            sym,
            text: String::new(),
            mods: Mods::default(),
        };
        let at = |sym, i, n| step(&key(sym), DOWN, i, n);
        assert_eq!(at(Keysym::Down, 0, 2), Some(1));
        assert_eq!(at(Keysym::Down, 1, 2), None);
        assert_eq!(at(Keysym::Up, 0, 2), None);
        assert_eq!(at(Keysym::End, 0, 2), Some(1));
        assert_eq!(at(Keysym::End, 0, 0), None);
        assert_eq!(at(Keysym::Right, 0, 2), None);
    }

    #[test]
    fn escape_closes_what_is_under_a_row_and_goes_back_to_it() {
        let (open, typed, times) = (signal(false), signal(String::new()), signal(0));
        let mut s = Session::new(Shot::new(300.0, 300.0), move || {
            card().child(
                line("a")
                    .on_click(move || {
                        times.update(|n| *n += 1);
                        open.set(true)
                    })
                    .on_close(move || open.set(false))
                    .below_when(
                        move || open.get(),
                        move || text_field(typed).bind(typed).autofocus().el().any(),
                    ),
            )
        })
        .unwrap();
        s.key(Keysym::Tab, Mods::default());
        s.key(Keysym::Return, Mods::default());
        s.settle();
        s.type_text("x");
        assert_eq!(typed.get(), "x", "what opened has the focus");
        s.key(Keysym::Escape, Mods::default());
        assert!(!open.get());
        s.settle();
        s.key(Keysym::Return, Mods::default());
        assert_eq!(times.get(), 2, "Enter is for the row again");
    }

    #[test]
    fn a_question_is_left_with_escape_and_no_is_what_enter_says() {
        let done = signal(0);
        let mut s = Session::new(Shot::new(400.0, 60.0), move || {
            confirm_button(
                msg!("Delete"),
                msg!("Forget"),
                msg!("Delete"),
                true,
                move || done.update(|n| *n += 1),
            )
        })
        .unwrap();
        let mut keys = |all: &[Keysym]| {
            for &k in all {
                s.key(k, Mods::default());
                s.settle();
            }
        };
        keys(&[Keysym::Tab, Keysym::Return, Keysym::Return]);
        assert_eq!(done.get(), 0, "the focus came to Cancel");
        keys(&[Keysym::Return, Keysym::Escape, Keysym::Return]);
        assert_eq!(done.get(), 0, "Escape is Cancel, and Enter asks again");
        keys(&[Keysym::Tab, Keysym::Return]);
        assert_eq!(done.get(), 1);
    }

    #[test]
    fn a_page_of_a_page_begins_at_the_way_back() {
        let way = signal(None::<Way>);
        let (shown, at) = (signal(true), signal(Vec::new()));
        let mut s = Session::new(Shot::new(400.0, 60.0), move || {
            provide_context(Back(way));
            div().child(show(
                move || shown.get(),
                move || {
                    let step = |n: &'static str| -> Option<Box<dyn Fn()>> {
                        Some(Box::new(move || at.update(|a: &mut Vec<_>| a.push(n))))
                    };
                    crumbs(vec![
                        ("a".into(), step("a")),
                        ("b".into(), step("b")),
                        ("c".into(), None),
                    ])
                },
            ))
        })
        .unwrap();
        s.settle();
        s.key(Keysym::Return, Mods::default());
        (way.get().unwrap().go)();
        assert_eq!(at.get(), ["b", "b"], "the nearest has the focus");
        shown.set(false);
        s.advance(std::time::Duration::from_millis(16));
        assert!(way.with(Option::is_none), "and goes with the page");
    }
}
