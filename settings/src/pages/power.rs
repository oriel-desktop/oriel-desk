//! The battery, how the machine trades speed for it, and how bright the
//! built-in screen is: UPower's battery, power-profiles-daemon's modes
//! (or tuned's, through UPower's name for them), and the kernel's backlight, set through
//! logind, which lets the session in front do that.

use std::time::Duration;

use oriel_ui::*;
use oriel_ui_lucide::{BATTERY, BATTERY_CHARGING};

use crate::kit::{self, card, line, section, slider_line};
use crate::lang::{msg, tr};
use crate::machine::power;
use crate::system::poll;

#[derive(Clone, Default, PartialEq)]
struct Power {
    /// The battery, if there is one: how full (0 to 1), whether it is
    /// charging, and how long until it is empty or full, in seconds.
    battery: Option<(f64, bool, i64)>,
    /// The modes there are, and the one in use.
    profiles: Vec<String>,
    profile: String,
    /// The backlight, by its name, with its brightness and the most.
    backlight: Option<(String, u32, u32)>,
}

fn power() -> Power {
    let (profiles, profile) = power::profiles();
    Power {
        battery: power::battery(),
        profiles,
        profile,
        backlight: power::backlight(),
    }
}

fn duration(seconds: i64) -> String {
    let (h, m) = (seconds / 3600, (seconds % 3600 + 30) / 60);
    if h > 0 {
        tr!("%1 h %2 min", h, m)
    } else {
        tr!("%1 min", m)
    }
}

pub fn page() -> El {
    let (known, again) = poll(Duration::from_secs(3), power);
    let get = move || known.get().unwrap_or_default();
    // What the slider was last moved to, shown until the kernel says the
    // same, so that it does not jump back while dragged.
    let moved = signal(None::<f32>);
    let set_profile = move |p: String| {
        background(
            move || power::set_profile(&p),
            move |_| again.update(|n| *n += 1),
        )
    };
    let set_level = move |level: f32| {
        let Some((device, _, max)) =
            known.with_untracked(|k| k.as_ref().and_then(|k| k.backlight.clone()))
        else {
            return;
        };
        // Never all the way down: on some screens that is off.
        let level = level.clamp(0.01, 1.0);
        moved.set(Some(level));
        let value = (level * max as f32).round() as u32;
        background(move || power::set_brightness(&device, value), |_| {});
    };
    let level = move || {
        moved.get().unwrap_or_else(|| {
            get()
                .backlight
                .map_or(0.0, |(_, now, max)| now as f32 / max as f32)
        })
    };
    let profiles = move || get().profiles;
    let profile = memo(move || get().profile);
    kit::page()
        .child(show(
            move || get().battery.is_some(),
            move || {
                section(tr!("Battery")).child(
                    card().child(
                        line(move || {
                            let (lvl, _, _) = get().battery.unwrap_or_default();
                            format!("{}%", (lvl * 100.0).round())
                        })
                        .icon_by(move || {
                            if get().battery.is_some_and(|b| b.1) {
                                BATTERY_CHARGING
                            } else {
                                BATTERY
                            }
                        })
                        .desc_colored(
                            move || {
                                let (_, charging, left) = get().battery.unwrap_or_default();
                                match (left > 0, charging) {
                                    (true, true) => tr!("Full in %1", duration(left)),
                                    (true, false) => tr!("%1 left", duration(left)),
                                    (false, true) => tr!("Plugged in").to_owned(),
                                    (false, false) => tr!("On battery").to_owned(),
                                }
                            },
                            move || {
                                let (lvl, charging, _) = get().battery.unwrap_or_default();
                                if !charging && lvl <= 0.15 {
                                    kit::look().danger
                                } else {
                                    kit::look().text2
                                }
                            },
                        ),
                    ),
                )
            },
        ))
        .child(
            section(tr!("Power mode"))
                .child(kit::choices().child(choose(profiles, move |profiles| {
                if profiles.is_empty() {
                    return vec![
                        line(tr!("No power modes"))
                            .desc(tr!("power-profiles-daemon is not running"))
                            .el()
                            .any(),
                    ];
                }
                profiles
                    .into_iter()
                    .map(|name| {
                        let (title, detail) = match name.as_str() {
                            "power-saver" => (
                                msg!("Power saver"),
                                msg!(
                                    "Slower; the battery lasts longer and the machine stays cooler"
                                ),
                            ),
                            "balanced" => (
                                msg!("Balanced"),
                                msg!("Fast when it has to be, and sparing the rest of the time"),
                            ),
                            _ => (
                                msg!("Performance"),
                                msg!("Faster, with more power used and more heat"),
                            ),
                        };
                        let mine = name.clone();
                        line(title.text())
                            .desc(detail.text())
                            .choice(move || profile.with(|p| *p == mine))
                            .on_click(move || set_profile(name.clone()))
                            .el()
                            .any()
                    })
                    .collect()
            }))),
        )
        .child(show(
            move || get().backlight.is_some(),
            move || {
                section(tr!("Brightness")).child(card().child(slider_line(
                    tr!("Screen brightness"),
                    move || format!("{}%", (level() * 100.0).round()),
                    (msg!("Dim"), msg!("Bright")),
                    (0.0, 1.0),
                    level,
                    set_level,
                )))
            },
        ))
        .child(show(
            move || {
                known.with(Option::is_some)
                    && get().battery.is_none()
                    && get().backlight.is_none()
                    && get().profiles.is_empty()
            },
            || {
                kit::notice(
                    tr!("Nothing to set"),
                    tr!("This machine has no battery, no backlight and no power modes"),
                )
            },
        ))
        .any()
}
