//! What is installed, followed: nothing on Linux says that a program was
//! installed or taken away, but its desktop entry comes or goes, so a
//! thread watches where those are and reads them again after a change,
//! whoever made it (a package manager, Flatpak, the user).

use std::path::{Path, PathBuf};
use std::time::Duration;

use oriel_ui::UiDispatcher;

use crate::watch::Watch;
use crate::{apps, icons};

/// How long nothing changes before what is there is read again: a package
/// puts its entry and its icons down one after the other, and then has
/// caches of them made.
const QUIET: Duration = Duration::from_secs(1);

/// Starts reading the entries and following them. Called once, after
/// `apps::start` and `icons::start`.
pub fn start() {
    let ui = UiDispatcher::current();
    std::thread::spawn(move || run(&ui));
}

fn run(ui: &UiDispatcher) {
    let mut known = None;
    loop {
        // Made anew each time, so that it has the directories there are
        // now. Each is watched before it is read, so that what changes in
        // between is read after; one that is not there is not waited for.
        let watch = Watch::new();
        let add = |dir: &Path| {
            if let Some(w) = &watch {
                w.add(dir);
            }
        };
        icon_dirs().iter().for_each(|dir| add(dir));
        let all = apps::read_all(add);
        if known.is_some() {
            icons::again(ui);
        }
        if known.as_ref() != Some(&all) {
            known = Some(all.clone());
            ui.post(move || apps::set(all));
        }
        match watch {
            Some(w) => w.wait(QUIET),
            None => {
                log::warn!("cannot watch for applications installed: no inotify");
                return;
            }
        }
    }
}

/// Where a change says that icons came or went: the top of hicolor, where
/// programs' icons are put and whose cache is written again after, and
/// the pixmaps. The many directories under hicolor are not watched.
fn icon_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = apps::icon_dirs()
        .into_iter()
        .map(|d| d.join("hicolor"))
        .collect();
    dirs.push("/usr/share/pixmaps".into());
    dirs
}
