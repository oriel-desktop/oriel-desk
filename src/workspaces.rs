//! Which workspace the primary screen shows, at the start of the bar: a
//! small dot for each workspace, the shown one's drawn out into a bar of
//! the accent. It is there only for a moment after another workspace is
//! shown, then fades away, and takes no input.

use std::cell::Cell;
use std::time::Duration;

use oriel_ui::*;

use crate::compositor::windows;
use crate::look::look;

/// A dot's size, how wide the shown workspace's is, and the room between
/// one and the next.
const DOT: f32 = 6.0;
const WIDE: f32 = 20.0;
const GAP: f32 = 6.0;
/// How far from the edge of the screen the first is.
const EDGE: f32 = 16.0;
/// How long they show after the last change.
const LASTS: Duration = Duration::from_millis(1500);
/// How they come and go, and how the bar glides from one dot to another.
const FADE: Curve = Curve::ms(200);
const GLIDE: Curve = Curve::ms(240);

pub fn view() -> El<kind::Div> {
    let w = windows();
    let at = memo(move || w.workspace.get());
    let count = memo(move || w.workspaces.get());
    let shown = switched(at);
    let seen = animate(move || if shown.get() { 1.0 } else { 0.0 }, FADE);
    row()
        .padding(Edges::x(EDGE))
        .gap(GAP)
        .items_center()
        .opacity(move || seen.get())
        .child(for_each(
            move || 0..count.get(),
            |n| *n,
            move |n| dot(move || at.get() == Some(n)),
        ))
}

/// One workspace's dot.
fn dot(shown: impl Fn() -> bool + 'static) -> El<kind::Div> {
    let t = animate(move || if shown() { 1.0 } else { 0.0 }, GLIDE);
    div()
        .size(DOT, DOT)
        .w(move || DOT + (WIDE - DOT) * t.get())
        .radius(DOT / 2.0)
        .background(move || look().menu_dim.mix(look().accent, t.get()))
}

/// Whether another workspace was shown within the last moment. Hearing
/// which one it is for the first time, or again once the connection to
/// the compositor is back, is no change.
fn switched(at: Memo<Option<usize>>) -> Signal<bool> {
    let shown = signal(false);
    let last = Cell::new(None);
    effect(move || {
        let now = at.get();
        let changed = last.replace(now).is_some() && now.is_some();
        shown.set(changed);
        if changed {
            // Another change runs this again, which drops the wait that
            // was under way: the last one's is what hides them.
            spawn_local(async move {
                sleep(LASTS).await;
                shown.set(false);
            })
            .detach();
        }
    });
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_for_a_moment_after_a_change() {
        let at = signal(None);
        let out = signal(None);
        let shot = Shot::new(100.0, 100.0);
        let mut s = Session::new(shot, move || {
            out.set(Some(switched(memo(move || at.get()))));
            div()
        })
        .unwrap();
        let shown = out.get_untracked().unwrap();
        let mut set = |to, wait| {
            at.set(to);
            s.advance(Duration::from_millis(wait));
            shown.get_untracked()
        };
        // Told for the first time, and told the same again.
        assert!(!set(Some(0), 50));
        assert!(!set(Some(0), 50));
        assert!(set(Some(1), 1000));
        // Another change keeps it longer; the same told again does not.
        assert!(set(Some(2), 1000));
        assert!(!set(Some(2), 600));
        // The connection lost while it shows, and made again.
        assert!(set(Some(1), 50));
        assert!(!set(None, 50));
        assert!(!set(Some(3), 50));
    }
}
