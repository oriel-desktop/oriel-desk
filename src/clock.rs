//! The time, near the right end of the bar, large:
//! the hour and minute, with a dot beside them while there are
//! notifications; resting on it says the date and how many there are. A
//! click opens what is behind it: a calendar (`crate::calendar`),
//! and under it the notification center (`crate::notify::center`).

use std::time::Duration;

use oriel_ui::*;
use oriel_ui_i18n::date;

use crate::lang::count;
use crate::look::look;
use crate::notify;
use crate::parts::{bar_button, label, panel_box};

/// The local time, as much of it as is shown.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct Now {
    year: i32,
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
        year: tm.tm_year + 1900,
        month: tm.tm_mon.clamp(0, 11) as usize,
        day: tm.tm_mday,
        weekday: tm.tm_wday.clamp(0, 6) as usize,
        hour: tm.tm_hour,
        minute: tm.tm_min,
    }
}

impl Now {
    /// What the bar shows: `14:05`.
    fn short(&self) -> String {
        format!("{:02}:{:02}", self.hour, self.minute)
    }

    /// The whole date: `2026年11月17日 星期二`, `Tuesday, November 17, 2026`.
    fn date(&self) -> String {
        date::date(Some(self.year), self.month, self.day, self.weekday)
    }
}

/// The time, followed: looked at every second, changed when the minute
/// does.
fn now() -> Signal<Now> {
    let now = signal(local());
    spawn_local(async move {
        let mut tick = interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            now.set_if_changed(local());
        }
    })
    .detach();
    now
}

/// What resting on it says: the date, and how many notifications
/// there are while there are any.
fn tip(date: String, n: usize) -> String {
    match n {
        0 => date,
        _ => format!(
            "{date}\n{}",
            count!(n, "%1 notification", "%1 notifications")
        ),
    }
}

pub fn view() -> El<kind::Div> {
    let now = now();
    let open = signal(false);
    let hovered = signal(false);
    let name_open = signal(false);
    effect(move || name_open.set(hovered.get() && !open.get()));
    let count = memo(move || notify::all().with(Vec::len));
    crate::compositor::close_overview_on(open);
    bar_button(move || open.get())
        .on_hover(move |over| hovered.set(over))
        .on_click(move |_| open.update(|o| *o = !*o))
        .popup(label(name_open, move || tip(now.get().date(), count.get())))
        .popup(
            Popup::menu(open, move || {
                panel_box(
                    col()
                        .padding(12.0)
                        .gap(10.0)
                        .child(crate::calendar::calendar(move || {
                            let n = now.get();
                            (n.year, n.month, n.day)
                        }))
                        .child(div().h(1.0).background(move || look().menu_line))
                        .child(notify::center()),
                )
            })
            .placement(Placement::AboveCentered),
        )
        .child(text(move || now.get().short()).font_size(18.0).nowrap())
        .child(show(
            move || count.get() > 0,
            move || {
                div().size(8.0, 8.0).radius(4.0).background(move || {
                    if open.get() {
                        look().selected_text
                    } else {
                        look().accent
                    }
                })
            },
        ))
}
