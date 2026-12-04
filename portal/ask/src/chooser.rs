//! Which screens or windows a program may see: what a program sharing
//! the screen asks (`screencast`), and one that would control the
//! desktop and see it too (`remote-desktop` with screens or windows).
//!
//! The screens are tiles, each with a small picture of it as it was when
//! asked ([`crate::shots`]), its make and model, its name and size; the
//! windows are lines under them, each with its program's icon, its title
//! and its program's name. A click chooses one, and again leaves it out;
//! where the program takes only one, choosing another puts it in its
//! place. The only one there is is chosen at once. Yes is pressed only
//! once something is chosen.

use std::collections::HashMap;

use oriel_ui::*;
use oriel_ui_lucide::{CHECK, icon};
use serde_json::{Value, json};

use crate::lang::tr;
use crate::look::look;
use crate::shots::Picture;
use crate::view::{self, Answer};
use crate::{apps, icons};

/// A screen's tile, and its picture's box in it.
const TILE: f32 = 176.0;
const PICTURE: f32 = 110.0;

/// Something that may be chosen: a screen by its name, a window by what
/// oriel calls it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pick {
    Output(String),
    Window(String),
}

/// Chooses `pick`, or leaves it out once chosen; where only one may be
/// had, it is in place of what was.
fn toggle(chosen: &mut Vec<Pick>, pick: Pick, multiple: bool) {
    if let Some(at) = chosen.iter().position(|p| *p == pick) {
        chosen.remove(at);
    } else if multiple {
        chosen.push(pick);
    } else {
        *chosen = vec![pick];
    }
}

/// What was chosen, as the answer's `choice` says it.
fn choice(chosen: &[Pick], remember: bool) -> Value {
    let outputs: Vec<&str> = chosen
        .iter()
        .filter_map(|pick| match pick {
            Pick::Output(name) => Some(name.as_str()),
            Pick::Window(_) => None,
        })
        .collect();
    let windows: Vec<&str> = chosen
        .iter()
        .filter_map(|pick| match pick {
            Pick::Window(identifier) => Some(identifier.as_str()),
            Pick::Output(_) => None,
        })
        .collect();
    let mut choice = json!({ "outputs": outputs, "windows": windows });
    if remember {
        choice["remember"] = true.into();
    }
    choice
}

/// What is chosen to begin with: the only thing there is, if that.
fn at_first(outputs: &[Value], windows: &[Value]) -> Vec<Pick> {
    let named = |one: &Value, key: &str| one[key].as_str().map(str::to_owned);
    let only = match (outputs, windows) {
        ([one], []) => named(one, "name").map(Pick::Output),
        ([], [one]) => named(one, "identifier").map(Pick::Window),
        _ => None,
    };
    only.into_iter().collect()
}

/// What the user is asked to do, as the program would have it.
fn asking(multiple: bool, screens: bool, windows: bool) -> &'static str {
    match (multiple, screens, windows) {
        (true, _, _) => tr!("Choose what it may see."),
        (false, true, false) => tr!("Choose the screen it may see."),
        (false, false, true) => tr!("Choose the window it may see."),
        (false, _, _) => tr!("Choose a screen or a window it may see."),
    }
}

pub fn view(
    question: Value,
    mut thumbs: HashMap<String, Picture>,
    say: fn(Value),
) -> El<kind::Div> {
    let answer = Answer::new(say);
    let who = view::who(&question);
    let multiple = question["multiple"] == true;
    let outputs = question["outputs"].as_array().cloned().unwrap_or_default();
    let windows = question["windows"].as_array().cloned().unwrap_or_default();
    let chosen = signal(at_first(&outputs, &windows));
    let remember = signal(false);
    let say_yes = move || {
        if !chosen.with_untracked(Vec::is_empty) {
            answer.yes(Some(choice(
                &chosen.get_untracked(),
                remember.get_untracked(),
            )));
        }
    };

    let remote = question["kind"] == "remote-desktop";
    let (title, words, yes): (Box<dyn Fn() -> String>, String, _) = if remote {
        (
            Box::new(move || tr!("%1 wants to control this computer", &who.get())),
            tr!(
                "It can use %1 as you do, and see what you choose, until you stop it.",
                &view::devices(&question),
            ),
            tr!("Allow"),
        )
    } else {
        (
            Box::new(move || tr!("%1 wants to see your screen", &who.get())),
            asking(multiple, !outputs.is_empty(), !windows.is_empty()).to_owned(),
            tr!("Share"),
        )
    };

    let mut card = view::card(600.0, title).child(view::more(words));
    if !outputs.is_empty() {
        let mut tiles = row().wrap().gap(12.0);
        for output in &outputs {
            let thumb = output["name"].as_str().and_then(|name| thumbs.remove(name));
            tiles = tiles.child(screen(output, thumb, chosen, multiple));
        }
        card = card.child(heading(tr!("Screens"))).child(tiles);
    }
    if !windows.is_empty() {
        let mut lines = col().gap(2.0);
        for one in &windows {
            lines = lines.child(window(one, chosen, multiple));
        }
        card = card
            .child(heading(tr!("Windows")))
            .child(scroll().max_h(240.0).child(lines));
    }
    if let Some(remember) = view::remember_box(&question, remember) {
        card = card.child(remember);
    }
    let ready = move || !chosen.with(Vec::is_empty);
    card = card.child(view::buttons(tr!("Cancel"), yes, answer, ready, say_yes));
    view::frame(card, answer, say_yes)
}

/// The words over a group of what may be chosen.
fn heading(words: &'static str) -> El<kind::Text> {
    text(words)
        .font_size(12.0)
        .font_weight(600)
        .color(move || look().card_dim)
}

/// Whether `pick` is chosen, followed.
fn is_chosen(chosen: Signal<Vec<Pick>>, pick: &Pick) -> Memo<bool> {
    let pick = pick.clone();
    memo(move || chosen.with(|all| all.contains(&pick)))
}

/// A screen's tile: its picture, its make and model, its name and size.
fn screen(
    output: &Value,
    thumb: Option<Picture>,
    chosen: Signal<Vec<Pick>>,
    multiple: bool,
) -> El<kind::Div> {
    let name = output["name"].as_str().unwrap_or_default().to_owned();
    let pick = Pick::Output(name.clone());
    let on = is_chosen(chosen, &pick);
    let described = output["description"]
        .as_str()
        .filter(|d| !d.is_empty())
        .unwrap_or(&name)
        .to_owned();
    let size = |i: usize| output["rect"][i].as_i64().unwrap_or_default();
    let said = format!("{name} · {}×{}", size(2), size(3));
    let mut picture = div()
        .w_full()
        .h(PICTURE)
        .radius(6.0)
        .clip()
        .background(Color::BLACK)
        .justify_center()
        .items_center();
    if let Some(thumb) = thumb {
        let shown = Image::rgba(thumb.width, thumb.height, thumb.rgba);
        picture = picture.child(image(shown).w_full().h_full().contain());
    }
    col()
        .w(TILE)
        .gap(6.0)
        .padding(Edges::all(6.0))
        .radius(10.0)
        .border(2.0, move || chosen_rim(on.get()))
        .hover(|l| l.background(look().hover))
        .on_click(move |_| chosen.update(|all| toggle(all, pick.clone(), multiple)))
        .child(picture)
        .child(
            text(described)
                .font_size(13.0)
                .nowrap()
                .ellipsis(Ellipsis::End)
                .color(move || look().menu_text),
        )
        .child(text(said).font_size(12.0).color(move || look().card_dim))
}

/// A window's line: its program's icon, its title, and its program's
/// name, with a tick while it is chosen.
fn window(window: &Value, chosen: Signal<Vec<Pick>>, multiple: bool) -> El<kind::Div> {
    let identifier = window["identifier"].as_str().unwrap_or_default().to_owned();
    let pick = Pick::Window(identifier);
    let on = is_chosen(chosen, &pick);
    let app = window["app"].as_str().unwrap_or_default().to_owned();
    let title = window["title"]
        .as_str()
        .filter(|t| !t.is_empty())
        .unwrap_or(tr!("Untitled"))
        .to_owned();
    let entries = apps::entries();
    let entry = memo(move || {
        entries
            .with(|all| apps::find(all, &app).map(|entry| (entry.name.clone(), entry.icon.clone())))
    });
    let fallback = window["app"].as_str().unwrap_or_default().to_owned();
    let name = move || {
        entry
            .get()
            .map_or_else(|| fallback.clone(), |(name, _)| name)
    };
    let picture = move || {
        let named = entry.get().and_then(|(_, icon)| icon);
        named.and_then(|icon| icons::path(&icon))
    };
    row()
        .gap(10.0)
        .padding(Edges::new(6.0, 10.0, 6.0, 10.0))
        .radius(8.0)
        .items_center()
        .border(2.0, move || chosen_rim(on.get()))
        .hover(|l| l.background(look().hover))
        .on_click(move |_| chosen.update(|all| toggle(all, pick.clone(), multiple)))
        .child(div().w(28.0).h(28.0).child(dynamic(move || {
            picture()
                .map(|path| image(path).w(28.0).h(28.0).contain().any())
                .into_iter()
                .collect::<Vec<_>>()
        })))
        .child(
            col()
                .grow()
                .child(
                    text(title)
                        .font_size(13.0)
                        .nowrap()
                        .ellipsis(Ellipsis::End)
                        .color(move || look().menu_text),
                )
                .child(text(name).font_size(12.0).color(move || look().card_dim)),
        )
        .child(show(
            move || on.get(),
            || icon(CHECK).tint(move || look().accent),
        ))
}

/// The rim of what may be chosen: the accent while it is.
fn chosen_rim(on: bool) -> Color {
    if on {
        look().accent
    } else {
        Color::TRANSPARENT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(name: &str) -> Pick {
        Pick::Output(name.into())
    }

    #[test]
    fn one_is_chosen_in_place_of_another_unless_more_are_taken() {
        let mut chosen = vec![];
        toggle(&mut chosen, out("DP-1"), false);
        toggle(&mut chosen, out("HDMI-A-1"), false);
        assert_eq!(chosen, [out("HDMI-A-1")]);
        toggle(&mut chosen, out("DP-1"), true);
        assert_eq!(chosen, [out("HDMI-A-1"), out("DP-1")]);
        toggle(&mut chosen, out("HDMI-A-1"), true);
        assert_eq!(chosen, [out("DP-1")]);
    }

    #[test]
    fn the_only_one_there_is_is_chosen_at_first() {
        let screen = json!({"name": "DP-1"});
        let window = json!({"identifier": "6aec3730-1"});
        assert_eq!(at_first(std::slice::from_ref(&screen), &[]), [out("DP-1")]);
        assert_eq!(
            at_first(&[], std::slice::from_ref(&window)),
            [Pick::Window("6aec3730-1".into())]
        );
        assert!(at_first(&[screen.clone(), screen], &[]).is_empty());
        assert!(at_first(&[json!({"name": "DP-1"})], &[window]).is_empty());
    }

    #[test]
    fn what_was_chosen_is_said_as_the_portal_reads_it() {
        let chosen = [out("DP-1"), Pick::Window("a".into())];
        assert_eq!(
            choice(&chosen, false),
            json!({"outputs": ["DP-1"], "windows": ["a"]})
        );
        assert_eq!(
            choice(&chosen[..1], true),
            json!({"outputs": ["DP-1"], "windows": [], "remember": true})
        );
    }
}
