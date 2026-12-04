//! The notifications that just came, in the top right corner of the
//! primary screen alone (the one oriel says shows the workspaces; the
//! others show none, and one left on a screen that is no longer the
//! primary is closed), the newest at the top, each for a while: as long
//! as it says, or six seconds, and longer while the pointer is on it; one
//! that is urgent, or says so, until it is dealt with. Each is a layer surface of
//! its own, as big as its card, so that what is around them takes the
//! pointer; the compositor draws how they come and go. Those that do
//! not fit in the first few places wait until one above goes.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use oriel_ui::*;
use oriel_ui_effect::Effect;
use oriel_ui_layer::{KeyboardMode, Layer, LayerRef, LayerSurface};

use super::card::{WIDTH, card};
use super::{all, hide, notifs};

/// How many show at once.
const PLACES: usize = 4;
/// The room between them, and from the screen's edges (or a panel's).
const GAP: f32 = 8.0;
const EDGE: f32 = 10.0;
/// How tall one is taken to be until it is measured.
const GUESS: f32 = 80.0;
/// How long one shows unless it says.
const USUAL: Duration = Duration::from_secs(6);

pub fn start() {
    let n = notifs();
    let shown = memo(move || {
        n.popups
            .with(|p| p.iter().take(PLACES).copied().collect::<Vec<_>>())
    });
    // How tall each is, as measured once it showed.
    let heights: Signal<HashMap<u32, f32>> = signal(HashMap::new());
    // How far down from the first each is.
    let offsets = memo(move || {
        let mut y = 0.0;
        shown.with(|ids| {
            ids.iter()
                .map(|id| {
                    let at = y;
                    y += heights.with(|h| h.get(id).copied().unwrap_or(GUESS)) + GAP;
                    (*id, at)
                })
                .collect::<HashMap<_, _>>()
        })
    });
    let open: Rc<RefCell<HashMap<(String, u32), WindowRef>>> = Rc::default();
    effect(move || {
        let ids = shown.get();
        let screens: Vec<_> = crate::compositor::primary().into_iter().collect();
        let mut open = open.borrow_mut();
        open.retain(|(screen, id), r| {
            let stays =
                ids.contains(id) && screens.iter().any(|s| &s.name == screen) && r.is_open();
            if !stays {
                r.close();
            }
            stays
        });
        for screen in &screens {
            for &id in &ids {
                let key = (screen.name.clone(), id);
                if open.contains_key(&key) {
                    continue;
                }
                let at = offsets.with_untracked(|o| o.get(&id).copied().unwrap_or(0.0));
                let window = LayerSurface::new(Layer::Top, "oriel-desk-notice")
                    .output(screen.name.clone())
                    .anchor(true, true, false, false)
                    .margin((EDGE + at) as i32, EDGE as i32, 0, 0)
                    .size(WIDTH, GUESS)
                    .keyboard(KeyboardMode::None)
                    .window();
                let r = open_window(window, move || banner(id, heights, offsets));
                open.insert(key, r);
            }
        }
        heights.update(|h| h.retain(|id, _| ids.contains(id)));
    });
}

/// One in the corner: its card, the surface made as tall as that and put
/// where it goes, and the time it shows for.
fn banner(
    id: u32,
    heights: Signal<HashMap<u32, f32>>,
    offsets: Memo<HashMap<u32, f32>>,
) -> El<kind::Div> {
    let me = current_window().expect("a banner is a window");
    // It comes in from the side and fades away. It does not glide: it
    // shows first at a guessed height and is made as tall as its card
    // after, which a glide would draw as a squeeze.
    oriel_ui_effect::comes(Effect::SlideRight, Effect::Fade);
    let r = NodeRef::new();
    let placed = r.shown();
    effect(move || {
        let Some(h) = placed.get().map(|s| s.rect.h.ceil()) else {
            return;
        };
        if h > 0.0 && heights.with_untracked(|m| m.get(&id) != Some(&h)) {
            heights.update(|m| {
                m.insert(id, h);
            });
            me.set_size(WIDTH, h);
        }
    });
    effect(move || {
        if let Some(at) = offsets.with(|o| o.get(&id).copied()) {
            me.set_margin((EDGE + at).round() as i32, EDGE as i32, 0, 0);
        }
    });

    let lasts = all().with_untracked(|a| {
        let n = a.iter().find(|n| n.id == id)?;
        match n.timeout {
            _ if n.critical => None,
            Some(0) => None,
            Some(ms) => Some(Duration::from_millis(ms.into())),
            None => Some(USUAL),
        }
    });
    let hovered = signal(false);
    if let Some(mut left) = lasts {
        spawn_local(async move {
            const TICK: Duration = Duration::from_millis(100);
            while !left.is_zero() {
                sleep(TICK).await;
                if !hovered.get_untracked() {
                    left = left.saturating_sub(TICK);
                }
            }
            hide(id);
        })
        .detach();
    }

    // Laid out at the top, as tall as it comes out, whatever the
    // surface's size is for now.
    col().w_full().h_full().items_start().child(
        card(id, true)
            .node_ref(r)
            .on_hover(move |over| hovered.set(over)),
    )
}
