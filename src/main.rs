//! oriel-desk: the oriel desktop's interface drawn with oriel-ui. For now
//! it is the bar along the bottom of the primary screen (the one oriel
//! says shows the workspaces; the others have none): the dock in the middle, with the
//! applications kept there and those that have windows, in the manner of
//! macOS Sierra, opening with a drawer of all the applications, and the
//! status icons, the tray, what is playing and the time at the right end,
//! and at the left the workspaces (`workspaces`), shown for a moment when
//! another is;
//! the status icons open the quick settings (`status`), with the ways
//! out of the session among them (`power`), what is playing
//! its player (`playing`), the time the notification center,
//! and notifications that come show in the top right corner.
//!
//! Behind the windows it draws the wallpaper (`wallpaper`), and on it the
//! files on the desktop (`files`).
//!
//! What it knows of the windows is what the compositor says on its own
//! socket (`compositor`); its settings, oriel-config's (`config`): how it
//! looks (`look`) and which applications are kept in the dock (`pinned`);
//! the wallpaper, xdg-desktop-portal-oriel's; the applications themselves, their desktop
//! entries (`apps`) and the icon theme (`icons`), followed as programs are
//! installed and taken away (`installed`); the tray, the session
//! bus (`tray`), as are the players (`player`, MPRIS, paused when the
//! headphones are taken out, `unplugged`), whose keys on the keyboard are the compositor's shortcuts, as are the desk's other keys
//! (`keys`: the overview, sound and brightness, shown for a moment by
//! `osd`, and Print Screen, `screenshot`); the notifications, oriel-notify's (`notify`); the on-screen keyboard,
//! oriel-osk's, shown from its button on the bar (`osk`).

mod apps;
mod calendar;
mod chime;
mod clipboard;
mod clock;
mod compositor;
mod config;
mod desktop;
mod dock;
mod files;
mod icons;
mod installed;
mod keys;
mod lang;
mod link;
mod look;
// Some of it is only the settings window's.
#[allow(dead_code)]
mod machine;
mod notify;
mod osd;
mod osk;
mod parts;
mod pinned;
mod player;
mod playing;
mod power;
mod screenshot;
mod status;
mod storage;
mod systemd;
mod tray;
mod unplugged;
mod wallpaper;
mod watch;
mod words;
mod workspaces;

fn main() -> oriel_ui::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    config::start();
    look::follow();
    icons::start();
    apps::start();
    installed::start();
    compositor::start();
    power::start();
    pinned::start();
    files::start();
    wallpaper::start();
    tray::start();
    player::start();
    status::start();
    storage::start();
    unplugged::start();
    notify::start();
    status::start_services();
    osk::start();
    osd::start();
    dock::start();
    oriel_ui::App::new().run()
}
