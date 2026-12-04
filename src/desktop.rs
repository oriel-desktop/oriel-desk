//! The end of the bar, pressed from the corner of the screen: it puts the windows of its screen out of sight, for
//! the desktop to be seen, and pressed again brings back the ones it put
//! away, the one that had the focus last so that it has it again.

use oriel_ui::*;

use crate::compositor::{self, windows};
use crate::lang::tr;
use crate::look::look;
use crate::parts::label;

/// How wide it is: half an icon.
const WIDTH: f32 = 9.0;

pub fn view(output: String) -> El<kind::Div> {
    let w = windows();
    // The windows it put out of sight, and the one that had the focus.
    let hidden = signal(Vec::<u64>::new());
    let had_focus = signal(None::<u64>);
    let hovered = signal(false);
    div()
        .w(WIDTH)
        .h_full()
        .background(Color::TRANSPARENT)
        .hover(|l| l.background(look().bar_hover))
        .active(|l| l.background(look().button_hover))
        .on_hover(move |over| hovered.set(over))
        .on_click(move |_| {
            hovered.set(false);
            compositor::close_overview();
            let workspace = w.workspace.get_untracked();
            let shown: Vec<u64> = w.all.with_untracked(|all| {
                all.iter()
                    .filter(|x| !x.minimized && x.on(&output, workspace))
                    .map(|x| x.id)
                    .collect()
            });
            if !shown.is_empty() {
                let focused = w.focused.get_untracked().filter(|f| shown.contains(f));
                for &id in &shown {
                    compositor::minimize(id);
                }
                hidden.set(shown);
                had_focus.set(focused);
                return;
            }
            // Those of them there still are, the one used longest ago
            // first so that they come back stacked as they were used,
            // and the one that had the focus last.
            let there: Vec<u64> = w
                .all
                .with_untracked(|all| all.iter().map(|x| x.id).collect());
            let recent = w.recent.get_untracked();
            let mut back: Vec<u64> = hidden
                .get_untracked()
                .into_iter()
                .filter(|id| there.contains(id))
                .collect();
            back.sort_by_key(|id| {
                std::cmp::Reverse(recent.iter().position(|r| r == id).unwrap_or(usize::MAX))
            });
            let focused = had_focus.get_untracked().filter(|f| back.contains(f));
            for &id in back.iter().filter(|&&id| Some(id) != focused) {
                compositor::focus(id);
            }
            if let Some(id) = focused {
                compositor::focus(id);
            }
            hidden.set(Vec::new());
            had_focus.set(None);
        })
        .popup(label(hovered, || tr!("Show desktop").to_owned()))
        // What sets it apart from the rest of the bar.
        .child(div().w(1.0).h_full().background(move || look().divider))
}
