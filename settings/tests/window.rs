//! The real binary, run with no Wayland display (kept from the user's
//! own by one that is not there), so that no window can be shown.

use std::path::PathBuf;
use std::process::Command;

fn settings(name: &str) -> Command {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_oriel-settings"));
    command
        .env("ORIEL_SETTINGS_SOCKET", root.join("settings.sock"))
        .env("WAYLAND_DISPLAY", root.join("no-display"));
    command
}

#[test]
fn without_a_display_it_says_so_and_ends() {
    let output = settings("windowless").arg("dock").output().unwrap();
    assert!(!output.status.success());
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("no window can be shown"), "{said}");
}

#[test]
fn what_is_neither_a_page_nor_a_tab_is_refused() {
    for args in [&["nowhere"][..], &["get", "oriel.desk"], &["--service"]] {
        let output = settings("unknown").args(args).output().unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("usage"));
    }
}
