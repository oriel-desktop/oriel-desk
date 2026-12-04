//! About the machine: what it is called, what runs on it, and what it is
//! made of. Read once, when the page opens.

use oriel_ui::*;
use oriel_ui_lucide::{COMPUTER, LAPTOP, SMARTPHONE, TABLET, icon};

use crate::kit::{self, by, card, fact, section};
use crate::lang::tr;
use crate::system::run;

#[derive(Clone, Default, PartialEq)]
struct Machine {
    host: String,
    system: String,
    kernel: String,
    processor: String,
    memory: String,
    disk: String,
    model: String,
    firmware: String,
    chassis: String,
}

fn read(path: &str) -> String {
    std::fs::read_to_string(path)
        .map(|t| t.trim().to_owned())
        .unwrap_or_default()
}

fn gigabytes(kib: f64) -> String {
    format!("{:.1} GiB", kib / 1048576.0)
}

fn machine() -> Machine {
    let os = read("/etc/os-release");
    let system = os
        .lines()
        .find_map(|l| l.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim_matches('"').to_owned())
        .unwrap_or_default();
    let cpu = read("/proc/cpuinfo");
    let models: Vec<&str> = cpu
        .lines()
        .filter(|l| l.starts_with("model name"))
        .filter_map(|l| l.split_once(':').map(|(_, v)| v.trim()))
        .collect();
    let processor = models
        .first()
        .map(|m| format!("{m} × {}", models.len()))
        .unwrap_or_default();
    let mem = read("/proc/meminfo");
    let field = |name: &str| {
        mem.lines()
            .find_map(|l| l.strip_prefix(name))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    let (total, free) = (field("MemTotal:"), field("MemAvailable:"));
    let memory = if total > 0.0 {
        tr!("%1, %2 used", gigabytes(total), gigabytes(total - free))
    } else {
        String::new()
    };
    let disk = run(&["df", "--output=pcent", "/"])
        .ok()
        .and_then(|t| t.lines().nth(1).map(|l| l.trim().to_owned()))
        .map(|p| tr!("%1 used", p))
        .unwrap_or_default();
    // What systemd-hostnamed reads from the firmware, which already mends
    // what makers write oddly there.
    let host = crate::machine::bus::properties(
        "org.freedesktop.hostname1",
        "/org/freedesktop/hostname1",
        "org.freedesktop.hostname1",
    )
    .unwrap_or_default();
    let said: Vec<String> = [
        "Chassis",
        "HardwareVendor",
        "HardwareModel",
        "FirmwareVendor",
        "FirmwareVersion",
    ]
    .map(|k| host.string(k))
    .to_vec();
    let at = |i: usize| said.get(i).cloned().unwrap_or_default();
    let named = |maker: String, what: String| {
        if what.is_empty() {
            String::new()
        } else if !maker.is_empty() && !what.to_lowercase().starts_with(&maker.to_lowercase()) {
            format!("{maker} {what}")
        } else {
            what
        }
    };
    Machine {
        host: read("/proc/sys/kernel/hostname"),
        system,
        kernel: read("/proc/sys/kernel/osrelease"),
        processor,
        memory,
        disk,
        model: named(at(1), at(2)),
        firmware: named(at(3), at(4)),
        chassis: at(0),
    }
}

pub fn page() -> El {
    let m = signal(Machine::default());
    background(machine, move |found| m.set(found));
    let get = move |f: fn(&Machine) -> String| move || m.with(f);
    kit::page()
        .child(
            row()
                .items_center()
                .gap(16.0)
                .child(
                    div()
                        .size(64.0, 64.0)
                        .radius(16.0)
                        .center()
                        .background(by(|l| l.accent_subtle))
                        .child(dynamic(move || {
                            let glyph = match m.with(|m| m.chassis.clone()).as_str() {
                                "laptop" | "convertible" => LAPTOP,
                                "tablet" => TABLET,
                                "handset" => SMARTPHONE,
                                _ => COMPUTER,
                            };
                            icon(glyph).size(32.0, 32.0).tint(by(|l| l.accent_text))
                        })),
                )
                .child(
                    col()
                        .gap(2.0)
                        .child(kit::page_title(get(|m| m.host.clone())))
                        .child(kit::row_desc(get(|m| m.system.clone()))),
                ),
        )
        .child(
            section(tr!("Software")).child(
                card()
                    .child(fact(tr!("Desktop"), "oriel"))
                    .child(fact(tr!("Kernel"), get(|m| m.kernel.clone()))),
            ),
        )
        .child(
            section(tr!("Hardware")).child(
                card()
                    .child(fact(tr!("Model"), get(|m| m.model.clone())))
                    .child(fact(tr!("Processor"), get(|m| m.processor.clone())))
                    .child(fact(tr!("Memory"), get(|m| m.memory.clone())))
                    .child(fact(tr!("System disk"), get(|m| m.disk.clone())))
                    .child(fact(tr!("Firmware"), get(|m| m.firmware.clone()))),
            ),
        )
        .any()
}
