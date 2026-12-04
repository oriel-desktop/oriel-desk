//! The seconds counted down on the bar between the button that begins a
//! recording and its beginning, for the user to get ready. They are the
//! desk's own: oriel-record is told to start once they are over, and
//! hears nothing of a countdown that is called off.

use std::cell::{Cell, OnceCell};
use std::time::Duration;

use oriel_ui::*;
use serde_json::json;

use super::services;

/// How many seconds are counted.
const FROM: u32 = 3;
/// How long the bar has to be drawn without the number before the
/// recording begins, which would otherwise have it in its first picture.
const GONE: Duration = Duration::from_millis(100);
/// How long oriel-record has to say that it records.
const TAKES: Duration = Duration::from_millis(500);

#[derive(Clone, PartialEq)]
pub struct Countdown {
    /// The screen that is to be recorded.
    pub output: String,
    /// The seconds left; none once the recording is being started.
    pub left: u32,
}

thread_local! {
    static NOW: OnceCell<Signal<Option<Countdown>>> = const { OnceCell::new() };
    /// Which countdown it is: one called off is not gone on with.
    static TURN: Cell<u64> = const { Cell::new(0) };
}

/// The countdown, while there is one.
pub fn now() -> Signal<Option<Countdown>> {
    NOW.with(|c| *c.get_or_init(|| Scope::root().run(|| signal(None))))
}

/// Counts down, and then has `output` recorded.
pub fn begin(output: String) {
    let turn = next();
    let now = now();
    now.set(Some(Countdown { output, left: FROM }));
    // The panel it was begun from goes before it is over.
    Scope::root().run(|| {
        spawn_local(async move {
            for left in (0..FROM).rev() {
                sleep(Duration::from_secs(1)).await;
                if TURN.with(Cell::get) != turn {
                    return;
                }
                now.update(|c| {
                    if let Some(c) = c {
                        c.left = left;
                    }
                });
            }
            sleep(GONE).await;
            if TURN.with(Cell::get) != turn {
                return;
            }
            if let Some(c) = now.get_untracked() {
                services::record().tell(json!({"do": "start", "output": c.output}));
            }
            sleep(TAKES).await;
            if TURN.with(Cell::get) == turn {
                now.set(None);
            }
        })
        .detach();
    });
}

/// Calls it off, even when oriel-record was told to start just now.
pub fn cancel() {
    next();
    let now = now();
    if now.with_untracked(|c| c.as_ref().is_some_and(|c| c.left == 0)) {
        services::record().tell(json!({"do": "stop"}));
    }
    now.set(None);
}

fn next() -> u64 {
    TURN.with(|t| {
        t.set(t.get() + 1);
        t.get()
    })
}
