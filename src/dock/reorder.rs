//! Putting the applications kept in the dock in another order: an icon
//! kept there dragged sideways follows the pointer, the others kept make
//! room where it would go, and let go of, it is kept there (`pinned::put`).
//! Only among those kept: the others come after them in the order their
//! windows came.

use std::time::Duration;

use oriel_ui::*;

use super::{SIZE, Tile};
use crate::pinned;

/// How long the others take to make room, and the one let go of to settle.
const GLIDE: Curve = Curve::ms(160);

#[derive(Clone, Copy)]
pub struct Reorder {
    tiles: Memo<Vec<Tile>>,
    /// The one dragged, and how far it has gone sideways.
    dragged: Signal<Option<String>>,
    by: Signal<f32>,
    /// The one just let go of, and how far it then was from its new place:
    /// for a moment every icon is put where it is to be at once (the order
    /// having changed under them), that one where it was let go of, from
    /// which it then glides into its place.
    landed: Signal<Option<(String, f32)>>,
}

impl Reorder {
    pub fn new(tiles: Memo<Vec<Tile>>) -> Self {
        Self {
            tiles,
            dragged: signal(None),
            by: signal(0.0),
            landed: signal(None),
        }
    }

    /// Whether an icon is being dragged: what the pointer passes over
    /// meanwhile shows nothing.
    pub fn dragging(&self) -> bool {
        self.dragged.with(Option::is_some)
    }

    /// Where the one dragged is among the kept, where it would go, and how
    /// many are kept.
    fn moves(&self) -> Option<(usize, usize, usize)> {
        let by = self.by.get();
        self.dragged.with(|key| {
            let key = key.as_ref()?;
            self.tiles.with(|t| {
                let kept = t.iter().take_while(|t| t.pinned).count();
                let from = t[..kept].iter().position(|t| &t.key == key)?;
                let to = (from as f32 + (by / SIZE).round()).clamp(0.0, (kept - 1) as f32);
                Some((from, to as usize, kept))
            })
        })
    }

    /// How far the icon `key` is from its place, gliding there unless it
    /// is the one dragged.
    pub fn offset(self, key: String) -> Signal<f32> {
        let mine = key.clone();
        animate_by(
            move || {
                if let Some(by) = self
                    .landed
                    .with(|l| l.as_ref().filter(|(k, _)| *k == key).map(|(_, by)| *by))
                {
                    return by;
                }
                let Some((from, to, kept)) = self.moves() else {
                    return 0.0;
                };
                let at = self.tiles.with(|t| t.iter().position(|t| t.key == key));
                match at {
                    Some(at) if at == from => {
                        // Not past either end of those kept.
                        self.by
                            .get()
                            .clamp(-(from as f32) * SIZE, (kept - 1 - from) as f32 * SIZE)
                    }
                    Some(at) if from < at && at <= to => -SIZE,
                    Some(at) if to <= at && at < from => SIZE,
                    _ => 0.0,
                }
            },
            move |_| {
                let dragged = self.dragged.with(|d| d.as_ref() == Some(&mine));
                if dragged || self.landed.with(Option::is_some) {
                    Curve::JUMP
                } else {
                    GLIDE
                }
            },
        )
    }

    /// What dragging the icon `key` does; nothing unless it is kept.
    pub fn drag(&self, key: &str, d: &Drag) {
        match d.phase {
            Phase::Start => {
                let kept = self
                    .tiles
                    .with_untracked(|t| t.iter().any(|t| t.pinned && t.key == key));
                if kept {
                    self.by.set(d.pos.x - d.start.x);
                    self.dragged.set(Some(key.to_owned()));
                }
            }
            Phase::Update if self.dragged.with_untracked(Option::is_some) => {
                self.by.set(d.pos.x - d.start.x);
            }
            Phase::End => {
                let Some((from, to, kept)) = untrack(|| self.moves()) else {
                    return;
                };
                let by = self
                    .by
                    .get_untracked()
                    .clamp(-(from as f32) * SIZE, (kept - 1 - from) as f32 * SIZE);
                let landed = self.landed;
                landed.set(Some((
                    key.to_owned(),
                    by - (to as f32 - from as f32) * SIZE,
                )));
                self.dragged.set(None);
                self.by.set(0.0);
                if from != to {
                    pinned::put(key, to);
                }
                // Once each has been put where it now is, the one let go
                // of glides into its place.
                spawn_local(async move {
                    sleep(Duration::from_millis(16)).await;
                    landed.set(None);
                })
                .detach();
            }
            Phase::Cancel => {
                self.dragged.set(None);
                self.by.set(0.0);
            }
            Phase::Update => {}
        }
    }
}
