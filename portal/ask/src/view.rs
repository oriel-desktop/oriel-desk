//! What is shown: the screen darkened, and in the middle a card with the
//! question, what it is about, and the answers. Enter is yes and Escape
//! no, as the buttons are; yes is not taken for the first moment.
//!
//! What is answered yes or no (a wallpaper, control of the desktop with
//! nothing to be shown) is asked here; what has screens or windows to be
//! chosen, by [`crate::chooser`], made of the same parts.

use std::collections::HashMap;

use oriel_ui::*;
use oriel_ui_widgets::{button, checkbox};
use serde_json::{Value, json};

use crate::apps;
use crate::lang::tr;
use crate::look::look;
use crate::shots::Picture;

/// How dark the screen is under the question.
const SHADE: Color = Color::rgba(0.0, 0.0, 0.0, 0.35);

/// How long yes cannot be said once the question shows: a click or Enter
/// meant for what was there before is not taken for it.
const ARMING: std::time::Duration = std::time::Duration::from_millis(500);

/// Whether a question is one asked here.
pub fn asked(question: &Value) -> bool {
    matches!(
        question["kind"].as_str(),
        Some("wallpaper" | "remote-desktop" | "screencast" | "screenshot" | "pick-color")
    )
}

/// Whether a question has screens or windows to be chosen.
pub fn chooses(question: &Value) -> bool {
    let some = |key: &str| question[key].as_array().is_some_and(|all| !all.is_empty());
    some("outputs") || some("windows")
}

pub fn view(question: Value, thumbs: HashMap<String, Picture>, say: fn(Value)) -> El<kind::Div> {
    if chooses(&question) {
        crate::chooser::view(question, thumbs, say)
    } else {
        yes_or_no(question, say)
    }
}

/// How the answer is said: once, and yes not before the question has
/// shown for a moment.
#[derive(Clone, Copy)]
pub struct Answer {
    pub armed: Signal<bool>,
    said: Signal<bool>,
    say: fn(Value),
}

impl Answer {
    pub fn new(say: fn(Value)) -> Self {
        let armed = signal(false);
        spawn_local(async move {
            sleep(ARMING).await;
            armed.set(true);
        })
        .detach();
        Self {
            armed,
            said: signal(false),
            say,
        }
    }

    /// Says yes, with what was chosen, if it may be said yet.
    pub fn yes(self, choice: Option<Value>) {
        if !self.said.get_untracked() && self.armed.get_untracked() {
            self.said.set(true);
            (self.say)(match choice {
                Some(choice) => json!({ "allow": true, "choice": choice }),
                None => json!({ "allow": true }),
            });
        }
    }

    pub fn no(self) {
        if !self.said.get_untracked() {
            self.said.set(true);
            (self.say)(json!({ "allow": false }));
        }
    }
}

/// The screen darkened with `card` in its middle; Escape is no, Enter
/// `enter`.
pub fn frame(card: El<kind::Div>, answer: Answer, enter: impl Fn() + 'static) -> El<kind::Div> {
    div()
        .w_full()
        .h_full()
        .background(SHADE)
        .justify_center()
        .items_center()
        .on_key(move |k| {
            if k.is(Keysym::Escape) {
                answer.no();
                true
            } else if k.is(Keysym::Return) || k.is(Keysym::KP_Enter) {
                enter();
                true
            } else {
                false
            }
        })
        .child(card)
}

/// The card, `width` wide, with what is asked at its top.
pub fn card(width: f32, title: impl IntoValue<String>) -> El<kind::Div> {
    col()
        .w(width)
        .padding(Edges::all(20.0))
        .gap(12.0)
        .radius(14.0)
        .background(move || look().menu)
        .border(1.0, move || look().menu_rim)
        .shadow(move || look().shadow)
        .child(
            text(title)
                .font_size(16.0)
                .font_weight(600)
                .color(move || look().menu_text),
        )
}

/// What a question says more, under what is asked.
pub fn more(words: impl IntoValue<String>) -> El<kind::Text> {
    text(words).font_size(13.0).color(move || look().card_dim)
}

/// Who asks, followed: the name of the program's desktop entry once the
/// entries are read, its id until then, or a word for one the portal could
/// not tell.
pub fn who(question: &Value) -> Memo<String> {
    let app = question["app"].as_str().unwrap_or_default().to_owned();
    let entries = apps::entries();
    memo(move || {
        if app.is_empty() {
            return tr!("An application").to_owned();
        }
        entries
            .with(|all| apps::find(all, &app).map(|entry| entry.name.clone()))
            .unwrap_or_else(|| app.clone())
    })
}

/// The box that says not to ask again, where the program would like that
/// (`persist`), for as long as it would, bound to `remember`.
pub fn remember_box(question: &Value, remember: Signal<bool>) -> Option<El<kind::Div>> {
    // Until the program ends (1), or until the user takes it back (2).
    let words = match question["persist"].as_u64()? {
        0 => return None,
        1 => tr!("Don't ask again while it runs"),
        _ => tr!("Don't ask again"),
    };
    Some(checkbox(false).bind(remember).label(words).el())
}

/// The two answers at the foot of the card: `no` and `yes`, yes pressed
/// only when `ready` says and the question has shown for a moment.
pub fn buttons(
    no: &'static str,
    yes: &'static str,
    answer: Answer,
    ready: impl Fn() -> bool + 'static,
    say_yes: impl Fn() + 'static,
) -> El<kind::Div> {
    row()
        .gap(8.0)
        .justify_end()
        .child(button(no).on_click(move || answer.no()))
        .child(
            button(yes)
                .primary()
                .disabled(move || !answer.armed.get() || !ready())
                .on_click(say_yes),
        )
}

/// The devices a program would control, in words.
pub fn devices(question: &Value) -> String {
    let devices: Vec<&str> = question["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|device| match device {
            "keyboard" => tr!("the keyboard"),
            "pointer" => tr!("the pointer"),
            "touchscreen" => tr!("the touchscreen"),
            other => other,
        })
        .collect();
    listed(&devices)
}

/// What is answered yes or no: a picture offered as the wallpaper, and
/// control of the desktop with nothing to be shown.
fn yes_or_no(question: Value, say: fn(Value)) -> El<kind::Div> {
    let answer = Answer::new(say);
    let who = who(&question);
    let remember = signal(false);
    let say_yes = move || {
        answer.yes(
            remember
                .get_untracked()
                .then(|| json!({ "remember": true })),
        )
    };
    let (title, words, yes): (Box<dyn Fn() -> String>, String, _) = match question["kind"].as_str()
    {
        Some("wallpaper") => (
            Box::new(move || tr!("%1 wants to change the wallpaper", &who.get())),
            tr!(
                "This picture is to be shown on %1.",
                wallpaper_on(&question),
            ),
            tr!("Set Wallpaper"),
        ),
        _ => (
            Box::new(move || tr!("%1 wants to control this computer", &who.get())),
            tr!(
                "It can use %1 as you do, until you stop it.",
                &devices(&question),
            ),
            tr!("Allow"),
        ),
    };
    let mut card = card(420.0, title);
    if question["kind"] == "wallpaper"
        && let Some(picture) = question["picture"].as_str()
    {
        card = card.child(
            image(std::path::PathBuf::from(picture))
                .w_full()
                .h(220.0)
                .radius(8.0)
                .cover(),
        );
    }
    card = card.child(more(words));
    if let Some(remember) = remember_box(&question, remember) {
        card = card.child(remember);
    }
    card = card.child(buttons(tr!("Deny"), yes, answer, || true, say_yes));
    frame(card, answer, say_yes)
}

/// Where a picture offered as the wallpaper is to be shown, in words.
fn wallpaper_on(question: &Value) -> &'static str {
    let on: Vec<&str> = question["on"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    match on.as_slice() {
        ["desktop"] => tr!("the desktop"),
        ["lock"] => tr!("the lock screen"),
        _ => tr!("the desktop and the lock screen"),
    }
}

/// Things one after another: `a`, `a and b`, `a, b and c`.
pub fn listed(things: &[&str]) -> String {
    match things {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{}{}{last}", rest.join(tr!(", ")), tr!(" and ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_known_is_asked() {
        assert!(asked(
            &json!({"kind": "wallpaper", "picture": "/a.png", "on": ["desktop"]})
        ));
        assert!(asked(
            &json!({"kind": "remote-desktop", "outputs": [], "windows": []})
        ));
        assert!(asked(
            &json!({"kind": "screencast", "outputs": [{"name": "DP-1"}], "windows": []})
        ));
        assert!(asked(&json!({"kind": "screenshot", "choose": "area"})));
        assert!(asked(&json!({"kind": "pick-color"})));
        assert!(!asked(&json!({"kind": "something new"})));
    }

    #[test]
    fn what_has_screens_or_windows_is_chosen() {
        assert!(!chooses(
            &json!({"kind": "remote-desktop", "outputs": [], "windows": []})
        ));
        assert!(chooses(
            &json!({"kind": "remote-desktop", "outputs": [{"name": "DP-1"}], "windows": []})
        ));
        assert!(chooses(
            &json!({"kind": "screencast", "outputs": [], "windows": [{"identifier": "a"}]})
        ));
        assert!(!chooses(&json!({"kind": "wallpaper"})));
    }

    #[test]
    fn things_are_listed_as_they_are_said() {
        assert_eq!(listed(&["a"]), "a");
        assert_eq!(listed(&["a", "b"]), format!("a{}b", tr!(" and ")));
        assert_eq!(
            listed(&["a", "b", "c"]),
            format!("a{}b{}c", tr!(", "), tr!(" and "))
        );
    }
}
