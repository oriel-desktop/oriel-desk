//! A month, as a grid of its days, over the notification center
//! (`crate::clock`): the month and year between arrows to the one
//! before and after, the days of the week from Monday, and six weeks
//! from the one of its first day, so that the grid keeps its height
//! whatever the month. Days of the months either side are dim, and
//! today is filled with the accent. Clicking the month and year comes
//! back to today's. The wheel turned over it goes to the month after
//! (down) or before (up); from one month to another the weeks scroll
//! by, as the weeks of one long calendar, rather than one grid taking
//! the place of the other.

use oriel_ui::*;
use oriel_ui_i18n::date;
use oriel_ui_lucide::{CHEVRON_LEFT, CHEVRON_RIGHT, icon};

use crate::look::look;

/// How wide a day is; seven of them make the calendar as wide as the
/// notifications under it.
const CELL: f32 = 340.0 / 7.0;

/// How high a week is.
const ROW: f32 = 34.0;

/// How far two fingers go on the touchpad for a month.
const TOUCHPAD_STEP: f32 = 50.0;

/// A month: its year and which of the year, from 0.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Month {
    year: i32,
    month: usize,
}

impl Month {
    fn step(self, by: i32) -> Month {
        let n = self.year * 12 + self.month as i32 + by;
        Month {
            year: n.div_euclid(12),
            month: n.rem_euclid(12) as usize,
        }
    }

    /// The week its first day is in, as `week` counts them.
    fn first_week(self) -> i32 {
        week(day_number(self.year, self.month, 1))
    }

    /// What the top says: `September 2026`, `2026年9月`.
    fn title(self) -> String {
        date::month(self.year, self.month)
    }
}

/// Days counted from 1 January 1970, of a date whose month is from 0
/// (Howard Hinnant's `days_from_civil`, whose years run from March, so
/// that the day a leap year adds is the last of one).
fn day_number(year: i32, month: usize, day: i32) -> i32 {
    let m = month as i32 + 1;
    let y = if m <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let of_era = y - era * 400;
    let of_year = (153 * ((m + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// The date of a day `day_number` counts: year, month from 0 and day.
fn date_of(n: i32) -> (i32, usize, i32) {
    let z = n + 719_468;
    let era = z.div_euclid(146_097);
    let of_era = z - era * 146_097;
    let years = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * years + years / 4 - years / 100);
    let mp = (5 * of_year + 2) / 153;
    let day = of_year - (153 * mp + 2) / 5 + 1;
    let month = (mp + 2) % 12;
    let year = years + era * 400 + i32::from(month < 2);
    (year, month as usize, day)
}

/// Weeks, from Monday, counted from the one 1 January 1970 (a Thursday)
/// is in.
fn week(day: i32) -> i32 {
    (day + 3).div_euclid(7)
}

/// The Monday of a week `week` counts.
fn monday(week: i32) -> i32 {
    week * 7 - 3
}

/// The calendar, opened on the month of `today` (year, month from 0,
/// day), which it follows to say which day is today.
pub fn calendar(today: impl Fn() -> (i32, usize, i32) + Copy + 'static) -> El<kind::Div> {
    let this = move || {
        let (year, month, _) = today();
        Month { year, month }
    };
    let shown = signal(this());
    let heading = row()
        .w(CELL * 7.0)
        .h(32.0)
        .items_center()
        .child(arrow(CHEVRON_LEFT).on_click(move |_| shown.update(|m| *m = m.step(-1))))
        .child(
            div().grow().center().child(
                div()
                    .padding(Edges::xy(8.0, 4.0))
                    .radius(6.0)
                    .hover(|l| l.background(look().hover))
                    .on_click(move |_| shown.set(this()))
                    .child(
                        text(move || shown.get().title())
                            .font_size(14.0)
                            .bold()
                            .color(move || look().menu_text),
                    ),
            ),
        )
        .child(arrow(CHEVRON_RIGHT).on_click(move |_| shown.update(|m| *m = m.step(1))));
    // From Monday.
    let weekdays = (1..8).fold(row(), |r, day| {
        r.child(
            div().size(CELL, 24.0).center().child(
                text(date::weekday_initial(day % 7))
                    .font_size(12.0)
                    .color(move || look().menu_dim),
            ),
        )
    });
    // `at` goes to how many weeks the first of the month shown is from
    // that of the first shown; the week it has passed is the top row of
    // seven, all moved up by as much of a week as it is past it, in a
    // window six weeks high.
    let first = shown.get_untracked().first_week();
    let at = animate(
        move || (shown.get().first_week() - first) as f32,
        Curve::SPRING,
    );
    let top = move || first + at.get().floor() as i32;
    let weeks = (0..7).fold(col().no_shrink(), |weeks, line| {
        weeks.child((0..7).fold(row(), |days, weekday| {
            days.child(day(shown, today, move || monday(top() + line) + weekday))
        }))
    });
    let grid = div()
        .w(CELL * 7.0)
        .h(ROW * 6.0)
        .clip()
        .child(weeks.offset_y(move || (at.get().floor() - at.get()) * ROW));
    // A notch of the wheel is a month, and the touchpad's way is added up
    // until it makes one; what is left over goes when the fingers lift.
    let wheeled = signal(0.0f32);
    col()
        .gap(2.0)
        .on_wheel(move |w| {
            if w.stopped {
                wheeled.set(0.0);
                return true;
            }
            let by = if w.notches.y != 0.0 {
                w.notches.y
            } else {
                w.delta.y / TOUCHPAD_STEP
            };
            let total = wheeled.get_untracked() + by;
            let months = total.trunc();
            wheeled.set(total - months);
            if months != 0.0 {
                shown.update(|m| *m = m.step(months as i32));
            }
            true
        })
        .child(heading)
        .child(weekdays)
        .child(grid)
}

/// The day `n` gives, as `day_number` counts them: dim unless of the
/// month `shown`.
fn day(
    shown: Signal<Month>,
    today: impl Fn() -> (i32, usize, i32) + Copy + 'static,
    n: impl Fn() -> i32 + Copy + 'static,
) -> El<kind::Div> {
    let is_today = move || date_of(n()) == today();
    div().size(CELL, ROW).center().child(
        div()
            .size(30.0, 30.0)
            .radius(15.0)
            .center()
            .background(move || {
                if is_today() {
                    look().accent
                } else {
                    Color::TRANSPARENT
                }
            })
            .child(
                text(move || date_of(n()).2.to_string())
                    .font_size(13.0)
                    .color(move || {
                        let (year, month, _) = date_of(n());
                        if is_today() {
                            look().selected_text
                        } else if shown.get() == (Month { year, month }) {
                            look().menu_text
                        } else {
                            look().menu_dim
                        }
                    }),
            ),
    )
}

fn arrow(which: oriel_ui_lucide::Icon) -> El<kind::Div> {
    div()
        .size(30.0, 30.0)
        .radius(6.0)
        .center()
        .color(move || look().menu_text)
        .hover(|l| l.background(look().hover))
        .child(icon(which).size(16.0, 16.0).symbolic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_and_weeks() {
        assert_eq!(day_number(1970, 0, 1), 0);
        assert_eq!(date_of(-1), (1969, 11, 31));
        // A leap day, and every day of four centuries there and back.
        assert_eq!(date_of(day_number(2024, 1, 29)), (2024, 1, 29));
        assert_eq!(date_of(day_number(2024, 1, 29) + 1), (2024, 2, 1));
        let from = day_number(1900, 0, 1);
        for n in from..from + 146_097 {
            let (y, m, d) = date_of(n);
            assert_eq!(day_number(y, m, d), n);
        }
        // 1 September 2026 is a Tuesday, so its grid begins on Monday 31
        // August, as in the picture it was drawn from; 1 January 2024 is
        // a Monday, its own grid's first day.
        let sep = Month {
            year: 2026,
            month: 8,
        };
        assert_eq!(date_of(monday(sep.first_week())), (2026, 7, 31));
        let jan = Month {
            year: 2024,
            month: 0,
        };
        assert_eq!(date_of(monday(jan.first_week())), (2024, 0, 1));
        assert_eq!(
            jan.step(-1),
            Month {
                year: 2023,
                month: 11
            }
        );
    }
}
