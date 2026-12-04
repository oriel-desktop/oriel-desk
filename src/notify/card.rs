//! One notification as it is drawn, in the corner and in the center
//! alike: its picture, who sent it, what it says, and its buttons. A
//! click on it does what its program says clicking it does (`default`),
//! the cross dismisses it, a link in it opens. However much it says, it
//! is held to a few lines (its line breaks taken as spaces, as the lines
//! a text may have are counted a paragraph at a time) and to `MAX_HEIGHT`.

use std::cell::RefCell;

use oriel_ui::*;
use oriel_ui_lucide::{BELL, X, icon};

use super::{Notice, all, dismiss, invoke, markup};
use crate::look::look;
use crate::{apps, icons};

/// How wide a card is, and how round.
pub const WIDTH: f32 = 340.0;
const RADIUS: f32 = 10.0;
/// The tallest a card may be, whatever it says and however many buttons
/// it has; what goes past it is cut off.
const MAX_HEIGHT: f32 = 240.0;
const PICTURE: f32 = 36.0;

/// Notification `id` as a card: in the corner (`passing`), as the quick
/// settings' panel is and with a little less of its body, or in the
/// center.
pub fn card(id: u32, passing: bool) -> El<kind::Div> {
    // Once it is gone it says what it said last, while it folds away.
    let last = RefCell::new(None);
    let notice = memo(move || {
        let now = all().with(|a| a.iter().find(|n| n.id == id).cloned());
        if now.is_some() {
            last.replace(now.clone());
        }
        now.or_else(|| last.borrow().clone())
    });
    let get = move |f: fn(&Notice) -> String| {
        move || notice.with(|n| n.as_ref().map(f).unwrap_or_default())
    };
    let by_default = memo(move || notice.with(|n| n.as_ref().is_some_and(Notice::by_default)));
    let critical = memo(move || notice.with(|n| n.as_ref().is_some_and(|n| n.critical)));

    let words = col()
        .grow()
        .min_w(0.0)
        .gap(1.0)
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(
                    text(get(|n| n.app.clone()))
                        .font_size(12.0)
                        .color(move || look().card_dim)
                        .nowrap()
                        .ellipsis(Ellipsis::End)
                        .grow(),
                )
                .child(close(id)),
        )
        .child(show(
            move || notice.with(|n| n.as_ref().is_some_and(|n| !n.summary.is_empty())),
            move || {
                text(get(|n| one_paragraph(&n.summary)))
                    .font_size(14.0)
                    .bold()
                    .color(move || look().card_text)
                    .max_lines(2)
                    .ellipsis(Ellipsis::End)
            },
        ))
        .child(dynamic(move || {
            let body = notice.with(|n| n.as_ref().map(|n| n.body.clone()).unwrap_or_default());
            if body.is_empty() {
                return Vec::new();
            }
            vec![
                text("")
                    .spans(markup::read(&body).into_iter().map(|mut r| {
                        r.text = one_paragraph(&r.text);
                        run(r)
                    }))
                    .font_size(13.0)
                    .color(move || look().card_text)
                    .max_lines(if passing { 3 } else { 6 })
                    .ellipsis(Ellipsis::End)
                    .any(),
            ]
        }))
        .child(buttons(id, notice));

    row()
        .w(WIDTH)
        .max_h(MAX_HEIGHT)
        .clip()
        .padding(10.0)
        .gap(10.0)
        .items_start()
        .radius(RADIUS)
        .background(move || if passing { look().menu } else { look().hover })
        .border(1.0, move || {
            if critical.get() {
                look().danger
            } else if passing {
                look().menu_rim
            } else {
                Color::TRANSPARENT
            }
        })
        .cursor(move || {
            if by_default.get() {
                Cursor::Pointer
            } else {
                Cursor::Default
            }
        })
        .on_click(move |_| {
            if by_default.get_untracked() {
                invoke(id, "default");
            }
        })
        .child(picture(notice))
        .child(words)
}

/// `text` with each line break, and the blanks around it, one space.
fn one_paragraph(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blanks = String::new();
    for c in text.chars() {
        if c.is_whitespace() {
            blanks.push(c);
            continue;
        }
        if blanks.contains(['\n', '\r']) {
            out.push(' ');
        } else {
            out.push_str(&blanks);
        }
        blanks.clear();
        out.push(c);
    }
    out.push_str(if blanks.contains(['\n', '\r']) { " " } else { &blanks });
    out
}

#[cfg(test)]
#[test]
fn line_breaks_become_spaces() {
    assert_eq!(one_paragraph("a\n\n  b\r\nc  d"), "a b c  d");
    assert_eq!(one_paragraph("\nfoo"), " foo");
    assert_eq!(one_paragraph("plain "), "plain ");
}

/// A run of the body: bold, italic, or a link that opens.
fn run(r: markup::Run) -> El<kind::Span> {
    let mut s = span(r.text);
    if r.bold {
        s = s.bold();
    }
    if r.italic {
        s = s.italic(true);
    }
    match r.link {
        Some(to) => s
            .color(move || look().link)
            .cursor(Cursor::Pointer)
            .on_click(move |_| apps::open(&to)),
        None => s,
    }
}

/// The notification's own picture; else its program's icon, as it names
/// it or as its desktop entry does; else a bell.
fn picture(notice: Memo<Option<Notice>>) -> El<kind::Div> {
    let shown = memo(move || {
        let n = notice.get()?;
        if let Some(path) = n.image {
            return Some((Image::from(path), true));
        }
        let named = (!n.icon.is_empty()).then(|| n.icon.clone()).or_else(|| {
            apps::entries().with(|e| apps::find(e, &n.entry).and_then(|e| e.icon.clone()))
        })?;
        icons::path(&named).map(|p| (Image::from(p), false))
    });
    div()
        .size(PICTURE, PICTURE)
        .center()
        .radius(move || match shown.get() {
            Some((_, true)) => 6.0,
            _ => 0.0,
        })
        .clip()
        .color(move || look().card_dim)
        .child(choose(
            move || shown.get(),
            |shown| match shown {
                Some((img, true)) => vec![image(img).size(PICTURE, PICTURE).cover().any()],
                Some((img, false)) => vec![image(img).size(PICTURE, PICTURE).contain().any()],
                None => vec![icon(BELL).size(22.0, 22.0).symbolic().any()],
            },
        ))
}

/// The cross that dismisses it, in the accent under the pointer.
fn close(id: u32) -> El<kind::Div> {
    div()
        .size(18.0, 18.0)
        .radius(9.0)
        .center()
        .color(move || look().card_dim)
        .hover(|l| l.background(look().selected).color(look().selected_text))
        .on_click(move |_| dismiss(id))
        .child(icon(X).size(12.0, 12.0).symbolic())
}

/// Its buttons, those that are not what clicking it does.
fn buttons(id: u32, notice: Memo<Option<Notice>>) -> El<kind::Div> {
    let actions = memo(move || {
        notice.with(|n| {
            n.iter()
                .flat_map(|n| n.actions.iter())
                .filter(|(key, _)| key != "default")
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    row()
        .wrap()
        .gap(6.0)
        .margin(move || {
            let any = actions.with(|a| !a.is_empty());
            Edges::new(if any { 6.0 } else { 0.0 }, 0.0, 0.0, 0.0)
        })
        .child(for_each(
            move || actions.get(),
            |(key, _)| key.clone(),
            move |(key, words)| {
                div()
                    .h(26.0)
                    .padding(Edges::x(10.0))
                    .center()
                    .radius(6.0)
                    .background(move || look().button)
                    .hover(|l| l.background(look().button_hover))
                    .on_click(move |_| invoke(id, &key))
                    .child(
                        text(words)
                            .font_size(13.0)
                            .color(move || look().card_text)
                            .nowrap(),
                    )
            },
        ))
}
