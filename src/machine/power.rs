//! The battery and what else runs on one (UPower), how the machine
//! trades speed for it (power-profiles-daemon, or tuned-ppd, by the name
//! UPower has given it), and the backlight: read from the kernel, and set
//! through logind, which lets the session in front do that.

use std::collections::HashMap;

use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use super::bus::{self, Props};

pub const UPOWER: &str = "org.freedesktop.UPower";
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const UPOWER_DEVICE: &str = "org.freedesktop.UPower.Device";
pub const PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const LOGIN1: &str = "org.freedesktop.login1";

/// The battery, if there is one: how full (0 to 1), whether it is
/// plugged in, and the seconds until it is empty or full (0 when not
/// known).
pub fn battery() -> Option<(f64, bool, i64)> {
    let b = bus::properties(
        UPOWER,
        "/org/freedesktop/UPower/devices/DisplayDevice",
        UPOWER_DEVICE,
    )
    .ok()?;
    if !b.flag("IsPresent") || b.get::<u32>("Type") != Some(2) {
        return None;
    }
    // Charging, full, or waiting to charge: plugged in.
    let plugged = matches!(b.get::<u32>("State"), Some(1 | 4 | 5));
    let left = b.get::<i64>(if plugged { "TimeToFull" } else { "TimeToEmpty" });
    Some((
        b.get::<f64>("Percentage").unwrap_or(0.0) / 100.0,
        plugged,
        left.unwrap_or(0),
    ))
}

/// What else UPower knows of that runs on a battery of its own (a mouse,
/// headphones): its kind, its model, and how full, in percent.
pub fn others() -> Vec<(u32, String, f64)> {
    let paths: Vec<OwnedObjectPath> =
        bus::call(UPOWER, UPOWER_PATH, UPOWER, "EnumerateDevices", &()).unwrap_or_default();
    paths
        .iter()
        .filter_map(|p| bus::properties(UPOWER, p.as_str(), UPOWER_DEVICE).ok())
        .filter(|d| !d.flag("PowerSupply") && d.flag("IsPresent") && !d.string("Model").is_empty())
        .map(|d| {
            (
                d.get::<u32>("Type").unwrap_or(0),
                d.string("Model"),
                d.get::<f64>("Percentage").unwrap_or(0.0),
            )
        })
        .collect()
}

/// The modes there are, from sparing to fast, and the one in use.
pub fn profiles() -> (Vec<String>, String) {
    let Ok(p) = bus::properties(PROFILES, PROFILES_PATH, PROFILES) else {
        return Default::default();
    };
    let mut all: Vec<String> = p
        .get::<Vec<HashMap<String, OwnedValue>>>("Profiles")
        .unwrap_or_default()
        .into_iter()
        .filter_map(|m| Props(m).get::<String>("Profile"))
        .collect();
    all.sort_by_key(|p| match p.as_str() {
        "power-saver" => 0,
        "balanced" => 1,
        _ => 2,
    });
    (all, p.string("ActiveProfile"))
}

pub fn set_profile(profile: &str) -> Result<(), String> {
    bus::set(PROFILES, PROFILES_PATH, PROFILES, "ActiveProfile", profile)
}

/// The backlight: its name, how bright it is and how bright it can be.
pub fn backlight() -> Option<(String, u32, u32)> {
    let e = std::fs::read_dir("/sys/class/backlight")
        .ok()?
        .next()?
        .ok()?;
    let read = |f: &str| {
        std::fs::read_to_string(e.path().join(f))
            .ok()?
            .trim()
            .parse::<u32>()
            .ok()
    };
    let max = read("max_brightness").filter(|m| *m > 0)?;
    Some((
        e.file_name().to_string_lossy().into_owned(),
        read("brightness")?,
        max,
    ))
}

/// Sets how bright a backlight is, through this session on logind: the
/// one `XDG_SESSION_ID` says (which the session sets), else the one this
/// process is of.
pub fn set_brightness(device: &str, value: u32) -> Result<(), String> {
    let session = match std::env::var("XDG_SESSION_ID") {
        Ok(id) if !id.is_empty() => bus::call::<_, OwnedObjectPath>(
            LOGIN1,
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "GetSession",
            &(id,),
        )?
        .to_string(),
        _ => "/org/freedesktop/login1/session/auto".to_owned(),
    };
    bus::tell(
        LOGIN1,
        &session,
        "org.freedesktop.login1.Session",
        "SetBrightness",
        &("backlight", device, value),
    )
}
