//! What a locked screen shows: its own picture, and in the corner at the
//! bottom right a card with the time, the date and who is to come back,
//! under what is playing while something is (`crate::playing`).
//! A press anywhere, Enter or a key that types, and the password is asked
//! for there, the picture darkening behind; Esc puts that away. The
//! password is checked by PAM (`crate::pam`) on another thread; the right
//! one has the card fade and the session unlocked.
//!
//! Every screen shows the picture, and only the primary one (the one the
//! compositor says shows the workspaces, `primary`, and gives the
//! keyboard to while locked) the card. What is typed, asked and said is
//! kept here once, in the thread's own scope, so that a screen that comes
//! or goes changes nothing of it, and a check still under way when one
//! goes is answered all the same.
//!
//! The picture is oriel-config's (`lock-wallpaper` in `oriel.desk`, else
//! the desktop's `wallpaper`), as oriel-desk's is; no picture, or no
//! settings, is the gradient oriel-desk draws. The user's own picture is
//! AccountsService's, asked for when the lock starts and again each time
//! it locks, so that one changed in the settings shows the next time.

use std::cell::OnceCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use oriel_ui::*;
use oriel_ui_i18n::date;
use oriel_ui_lucide::{EYE, EYE_OFF};

use crate::config::{self, DESK};
use crate::lang::tr;
use crate::look::look;
use crate::machine::accounts;
use crate::pam::{self, Outcome};

/// How long the card takes to go once the password was right, before
/// the session is unlocked.
const LEAVING: Duration = Duration::from_millis(220);

/// How the card opens up for the password and closes again, and the
/// picture darkens behind, together.
const OPENING: Curve = Curve::ms(300);

#[derive(Clone, Copy)]
pub struct Face {
    /// What is typed into the field.
    typed: Signal<String>,
    /// Whether the password is shown in plain text instead of dots.
    revealed: Signal<bool>,
    /// The password is asked for: not until a press or a key says that
    /// someone is there to give it.
    asking: Signal<bool>,
    /// What went wrong, said under the field.
    trouble: Signal<String>,
    /// PAM is checking what was typed.
    checking: Signal<bool>,
    /// The password was right: the card goes, and the session opens.
    leaving: Signal<bool>,
    /// Caps Lock is on, as the compositor says.
    pub caps: Signal<bool>,
    /// The time, looked at every second.
    now: Signal<Now>,
    /// The name of the primary screen, as the compositor last said
    /// (`crate::when`): the one whose `workspace` event has a workspace.
    pub primary: Signal<Option<String>>,
    /// The user's picture, as AccountsService last gave it.
    user_picture: Signal<Option<Arc<[u8]>>>,
}

thread_local! {
    static FACE: OnceCell<Face> = const { OnceCell::new() };
}

fn make_face() -> Face {
    let f = Face {
        typed: signal(String::new()),
        revealed: signal(false),
        asking: signal(false),
        trouble: signal(String::new()),
        checking: signal(false),
        leaving: signal(false),
        caps: signal(false),
        now: signal(local()),
        primary: signal(None),
        user_picture: signal(None),
    };
    // What went wrong is not said to the next one who comes.
    effect(move || {
        if !f.asking.get() {
            f.trouble.set(String::new());
            f.typed.set(String::new());
            f.revealed.set(false);
        }
    });
    f
}

/// Makes what every screen shares. Called once, before anything asks.
pub fn start() {
    let f = make_face();
    FACE.with(|c| {
        let _ = c.set(f);
    });
    ask_user_picture(f);
    spawn_local(async move {
        let mut tick = interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            f.now.set_if_changed(local());
        }
    })
    .detach();
}

pub fn face() -> Face {
    FACE.with(|c| *c.get().expect("face::start was called"))
}

/// As it is when the session is locked anew: nothing asked or said.
pub fn reset() {
    let f = face();
    f.asking.set(false);
    f.typed.set(String::new());
    f.revealed.set(false);
    f.trouble.set(String::new());
    f.leaving.set(false);
    ask_user_picture(f);
}

/// Asks AccountsService for the user's picture, off this thread. The one
/// there is kept while it cannot be asked: it is only a picture.
fn ask_user_picture(f: Face) {
    Scope::root().run(|| {
        background(accounts::mine, move |found| {
            if let Ok(account) = found {
                f.user_picture.set_if_changed(account.picture);
            }
        });
    });
}

/// Checks what was typed, unless it is being checked or there is nothing.
fn submit(f: Face) {
    if f.checking.get_untracked() || f.leaving.get_untracked() {
        return;
    }
    let password = f.typed.get_untracked();
    if password.is_empty() {
        return;
    }
    f.checking.set(true);
    f.trouble.set(String::new());
    // In the thread's own scope: the screen it was typed on may go
    // before the answer comes, and the answer is every screen's.
    Scope::root().run(|| {
        background(
            move || pam::check(password),
            move |outcome| {
                f.checking.set(false);
                f.typed.set(String::new());
                let said = match outcome {
                    Outcome::Right => {
                        f.leaving.set(true);
                        spawn_local(async move {
                            sleep(LEAVING).await;
                            crate::unlock();
                        })
                        .detach();
                        return;
                    }
                    Outcome::Wrong(said) => {
                        said.unwrap_or_else(|| tr!("Incorrect password").into())
                    }
                    Outcome::TooMany(said) => {
                        said.unwrap_or_else(|| tr!("Too many attempts").into())
                    }
                    Outcome::Failed(why) => tr!("Could not check: %1", why),
                };
                f.trouble.set(said);
            },
        );
    });
}

/// Whether the screen of that name is the primary one: the one the
/// compositor said, or the first while it has said none that is there.
fn is_primary(f: Face, name: &str) -> bool {
    let outputs = outputs();
    let named = f.primary.get();
    let primary = outputs
        .iter()
        .find(|o| Some(&o.name) == named.as_ref())
        .or(outputs.first());
    primary.is_some_and(|o| o.name == name)
}

/// What one screen shows: the picture, and on the primary one the card.
pub fn view(output: Output) -> El {
    let f = face();
    let primary = memo(move || is_primary(f, &output.name));
    let dim = animate(move || if f.asking.get() { 1.0 } else { 0.0 }, OPENING);
    let gone = animate(
        move || if f.leaving.get() { 1.0 } else { 0.0 },
        Curve::ms(200),
    );
    div()
        .size(part(1.0), part(1.0))
        .background(Color::BLACK)
        .cursor(Cursor::Default)
        .on_click(move |_| f.asking.set(true))
        .on_key(move |k| {
            if k.is(Keysym::Escape) {
                if !f.checking.get_untracked() {
                    f.asking.set(false);
                }
                return true;
            }
            if f.asking.get_untracked() {
                return false;
            }
            if k.is(Keysym::Return) || k.is(Keysym::KP_Enter) {
                f.asking.set(true);
                return true;
            }
            // A key that types begins the password with what it types.
            let typing = !k.text.is_empty() && !k.text.chars().any(char::is_control);
            if typing && !k.mods.ctrl && !k.mods.alt && !k.mods.logo {
                f.typed.set(k.text.clone());
                f.asking.set(true);
                return true;
            }
            false
        })
        .child(picture())
        // Over the picture while the password is asked for, darkening it.
        .child(
            div()
                .absolute()
                .size(part(1.0), part(1.0))
                .pass_through()
                .background(move || Color::BLACK.alpha(0.4 * dim.get())),
        )
        .child(show(
            move || primary.get(),
            move || {
                col()
                    .absolute()
                    .right(48.0)
                    .bottom(48.0)
                    .gap(12.0)
                    .opacity(move || 1.0 - gone.get())
                    .child(crate::playing::card())
                    .child(card(f))
            },
        ))
        .any()
}

fn picture() -> El {
    let fill = || div().absolute().size(part(1.0), part(1.0)).pass_through();
    fill()
        .child(choose(
            || {
                let picture = config::word(DESK, "lock-wallpaper")
                    .or_else(|| config::word(DESK, "wallpaper"));
                picture.map(PathBuf::from)
            },
            move |path| match path {
                Some(path) => image(Image::file(path))
                    .size(part(1.0), part(1.0))
                    .cover()
                    .any(),
                None => {
                    let (top, bottom) = oriel_ui::palette::WALLPAPER_GRADIENT;
                    div()
                        .size(part(1.0), part(1.0))
                        .gradient(Gradient::linear(
                            Angle::deg(160.0),
                            [(0.0, Color::from_rgb(top)), (1.0, Color::from_rgb(bottom))],
                        ))
                        .any()
                }
            },
        ))
        .any()
}

/// The card: the time, the date and the user's name, and while asked,
/// the field, that Caps Lock is on and what went wrong, for each of which
/// the card opens up (`unfold`).
fn card(f: Face) -> El<kind::Div> {
    let name = pam::full_name().unwrap_or_default();
    col()
        .w(320.0)
        .padding(24.0)
        .radius(18.0)
        .background(move || look().menu)
        .border(1.0, move || look().menu_rim)
        .shadow(move || look().shadow)
        .color(move || look().menu_text)
        .child(
            col()
                .gap(6.0)
                .child(
                    text(move || f.now.get().time())
                        .font_size(56.0)
                        .font_weight(300)
                        .nowrap(),
                )
                .child(
                    text(move || f.now.get().date())
                        .font_size(15.0)
                        .color(move || look().menu_dim),
                )
                .child(div().h(10.0))
                .child(
                    row()
                        .items_center()
                        .gap(10.0)
                        .child(user_picture(f, &name))
                        .child(text(name).font_size(15.0).bold()),
                ),
        )
        .child(unfold(move || f.asking.get(), 12.0, move || field(f)))
        .child(unfold(
            move || f.asking.get() && f.caps.get(),
            6.0,
            move || {
                text(tr!("Caps Lock is on"))
                    .font_size(13.0)
                    .color(move || look().menu_dim)
            },
        ))
        .child(unfold(
            move || f.trouble.with(|t| !t.is_empty()),
            6.0,
            move || {
                // What was last said, still there to read while it goes.
                let said = signal(f.trouble.get_untracked());
                effect(move || {
                    let now = f.trouble.get();
                    if !now.is_empty() {
                        said.set_if_changed(now);
                    }
                });
                text(said).font_size(13.0).color(move || look().danger)
            },
        ))
}

/// What is there while `when` is true, `above` under what is before it:
/// the card grows to make room for it as it fades in, and closes again as
/// it fades out. It is laid out as tall as it comes out from the first,
/// in a box of no more height than is open yet.
fn unfold<K: kind::Kind>(
    when: impl Fn() -> bool + 'static,
    above: f32,
    view: impl Fn() -> El<K> + 'static,
) -> El<kind::Fragment> {
    transition(when, OPENING, move |open| {
        let whole = NodeRef::new();
        let placed = whole.shown();
        // On whole physical pixels, so that all that is above it moves by
        // the same, each line of text as far as the next.
        let height = memo(move || {
            let open = open.get();
            placed
                .get()
                .map_or(0.0, |p| (p.rect.h * open * p.scale).round() / p.scale)
        });
        div().h(height).no_shrink().clip().opacity(open).child(
            col()
                .absolute()
                .top(0.0)
                .left(0.0)
                .w_full()
                .padding(Edges::new(above, 0.0, 0.0, 0.0))
                .node_ref(whole)
                .child(view()),
        )
    })
}

/// The user's picture, round, or the first letter of the name while
/// there is none.
fn user_picture(f: Face, name: &str) -> El {
    let letter: String = name
        .chars()
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .collect();
    div()
        .size(36.0, 36.0)
        .no_shrink()
        .radius(18.0)
        .clip()
        .center()
        .background(move || look().accent.alpha(0.25))
        .child(dynamic(move || match f.user_picture.get() {
            Some(bytes) => image(Image::bytes(bytes))
                .size(part(1.0), part(1.0))
                .cover()
                .any(),
            None => text(letter.clone()).font_size(15.0).bold().any(),
        }))
        .any()
}

fn field(f: Face) -> El<kind::Div> {
    let typing = NodeRef::new();
    let field = row()
        .gap(6.0)
        .items_center()
        .child(
            row()
                .h(36.0)
                .grow()
                .min_w(0.0)
                .padding(Edges::x(12.0))
                .items_center()
                .radius(9.0)
                .background(move || look().hover)
                .child(
                    input(f.typed)
                        .node_ref(typing)
                        .grow()
                        .min_w(0.0)
                        .font_size(15.0)
                        .password(move || !f.revealed.get())
                        // Nor while it goes, when nothing is asked.
                        .read_only(move || f.checking.get() || !f.asking.get())
                        .placeholder(move || {
                            if f.checking.get() {
                                tr!("Checking…")
                            } else {
                                tr!("Password")
                            }
                            .to_owned()
                        })
                        .on_change(move |t| f.typed.set(t))
                        .on_submit(move || submit(f)),
                ),
        )
        .child(
            div()
                .size(36.0, 36.0)
                .no_shrink()
                .center()
                .radius(9.0)
                .focus(Focus::Never)
                .background(move || look().hover)
                .color(move || {
                    if f.revealed.get() {
                        look().menu_text
                    } else {
                        look().menu_dim
                    }
                })
                .hover(|l| l.background(look().button_hover).color(look().menu_text))
                .on_click(move |_| {
                    if f.asking.get_untracked() {
                        f.revealed.update(|r| *r = !*r);
                    }
                })
                .child(
                    image(move || if f.revealed.get() { EYE_OFF } else { EYE }.image())
                        .size(16.0, 16.0)
                        .symbolic(),
                ),
        );
    // Asked for again before it was gone, or by a press elsewhere, which
    // took the keyboard from it, it takes it back.
    effect(move || {
        if f.asking.get() {
            typing.focus();
        }
    });
    field
}

/// The local time, as much of it as is shown.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Now {
    /// From 0.
    month: usize,
    day: i32,
    /// From Sunday, 0.
    weekday: usize,
    hour: i32,
    minute: i32,
}

fn local() -> Now {
    // SAFETY: `time` with no out pointer, and `localtime_r` into a `tm`
    // of our own.
    let tm = unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm
    };
    Now {
        month: tm.tm_mon.clamp(0, 11) as usize,
        day: tm.tm_mday,
        weekday: tm.tm_wday.clamp(0, 6) as usize,
        hour: tm.tm_hour,
        minute: tm.tm_min,
    }
}

impl Now {
    fn time(&self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }

    /// `11月17日 星期二`, `Tuesday, November 17`.
    fn date(&self) -> String {
        date::date(None, self.month, self.day, self.weekday)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: Mods = Mods {
        ctrl: true,
        shift: false,
        alt: false,
        logo: false,
    };

    #[test]
    fn toggle_password_visibility_keeps_focus_and_resets_when_closed() {
        let holder = signal(None::<Face>);
        let mut s = Session::new(Shot::new(272.0, 36.0), move || {
            let f = make_face();
            f.asking.set(true);
            f.typed.set(String::from("hunter2"));
            holder.set(Some(f));
            field(f)
        })
        .unwrap();
        let f = holder.get().unwrap();

        // Hidden by default: copying from a password input produces nothing.
        assert!(!f.revealed.get());
        s.key(Keysym::a, CTRL);
        s.key(Keysym::c, CTRL);
        assert_eq!(s.clipboard(), "");

        // Clicking the button next to the input reveals the password without
        // taking keyboard focus away from the input.
        s.click(254.0, 18.0);
        s.advance(Duration::from_millis(16));
        assert!(f.revealed.get());
        s.key(Keysym::a, CTRL);
        s.key(Keysym::c, CTRL);
        assert_eq!(s.clipboard(), "hunter2");

        // Typing still goes into the input after toggling.
        s.key(Keysym::Right, Mods::default());
        s.type_text("!");
        assert_eq!(f.typed.get(), "hunter2!");

        // Clicking the button again hides the password.
        s.click(254.0, 18.0);
        s.set_clipboard("");
        s.advance(Duration::from_millis(16));
        assert!(!f.revealed.get());
        s.key(Keysym::a, CTRL);
        s.key(Keysym::c, CTRL);
        assert_eq!(s.clipboard(), "");

        // Leaving the prompt resets visibility back to hidden.
        s.click(254.0, 18.0);
        assert!(f.revealed.get());
        f.asking.set(false);
        s.advance(Duration::from_millis(16));
        assert!(!f.revealed.get());
        assert_eq!(f.typed.get(), "");
    }
}
