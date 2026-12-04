//! What the pages read of the system that has no socket of ours and is
//! not asked directly (`crate::machine`): programs run and their output
//! read (`gio`, `locale`, `df`…), files, and where the user's files are. What changes by itself is asked again
//! every so often while its page shows (`poll`), and no longer once the
//! page is gone.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use oriel_ui::{Signal, signal, sleep, spawn_local, unblock};

/// Runs a program and gives what it wrote, or what it complained of.
pub fn run(args: &[&str]) -> Result<String, String> {
    let Some((program, rest)) = args.split_first() else {
        return Err(String::new());
    };
    let out = Command::new(program)
        .args(rest)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let said = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(if said.is_empty() {
            format!("{program} failed")
        } else {
            said
        })
    }
}

/// What `work` finds, asked at once and then every `period`, as long as
/// the scope it is made in (a page) lasts; `None` until first found.
pub fn poll<T: Send + PartialEq + 'static>(
    period: Duration,
    work: fn() -> T,
) -> (Signal<Option<T>>, Signal<u32>) {
    let found = signal(None);
    // Bumped to ask again at once, as after a change.
    let again = signal(0u32);
    spawn_local(async move {
        loop {
            let seen = again.get_untracked();
            let v = unblock(work).await;
            found.set_if_changed(Some(v));
            let mut waited = Duration::ZERO;
            while waited < period && again.get_untracked() == seen {
                sleep(Duration::from_millis(100)).await;
                waited += Duration::from_millis(100);
            }
        }
    });
    (found, again)
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
}

pub fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
}

pub fn data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".local/share"))
}

/// Where desktop entries are looked for, the user's first.
pub fn data_dirs() -> Vec<PathBuf> {
    let dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    std::iter::once(data_home())
        .chain(dirs.split(':').filter(|d| !d.is_empty()).map(PathBuf::from))
        .collect()
}

/// The keys of a desktop entry's `[Desktop Entry]` group.
pub fn entry_keys(text: &str) -> Vec<(String, String)> {
    let mut keys = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            inside = line == "[Desktop Entry]";
            continue;
        }
        if !inside || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            keys.push((k.trim().to_owned(), v.trim().to_owned()));
        }
    }
    keys
}

/// What an entry says of `key` in the session's language, else plainly.
pub fn said(keys: &[(String, String)], key: &str) -> Option<String> {
    let lang = crate::lang::locale();
    let short = lang.split('_').next().unwrap_or_default().to_owned();
    let find = |k: &str| keys.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    find(&format!("{key}[{lang}]"))
        .or_else(|| find(&format!("{key}[{short}]")))
        .or_else(|| find(key))
}

/// An application's name, from its desktop entry (`id` with or without
/// `.desktop`), in the session's language where the entry has it.
pub fn app_name(id: &str) -> Option<String> {
    let id = id.trim_end_matches(".desktop");
    let entry = data_dirs()
        .into_iter()
        .find_map(|d| std::fs::read_to_string(d.join(format!("applications/{id}.desktop"))).ok())?;
    said(&entry_keys(&entry), "Name")
}

/// The desktop entries of applications, by id, each with its keys.
pub fn applications() -> Vec<(String, Vec<(String, String)>)> {
    let mut seen = std::collections::HashSet::new();
    let mut all = Vec::new();
    for dir in data_dirs() {
        let Ok(read) = std::fs::read_dir(dir.join("applications")) else {
            continue;
        };
        for e in read.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".desktop") else {
                continue;
            };
            if !seen.insert(id.to_owned()) {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(e.path()) {
                all.push((id.to_owned(), entry_keys(&text)));
            }
        }
    }
    all
}

/// Changes the user's own password with the system's `passwd`, which may
/// write it where the user cannot (AccountsService would have an
/// administrator asked). It is run in English and answered on its
/// prompts as they come: the current password, then the new one twice.
/// A prompt more is the system refusing the new one, which `passwd`
/// would ask for again; it is stopped then, and what it said given.
pub fn change_password(current: &str, new: &str) -> Result<(), String> {
    use std::io::{Read, Write};
    // Stopped after a minute, should it ask for something else and wait.
    let mut child = Command::new("timeout")
        .args(["60", "passwd"])
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("timeout: {e}"))?;
    let (Some(mut input), Some(mut said)) = (child.stdin.take(), child.stderr.take()) else {
        return Err("passwd".into());
    };
    let mut heard = String::new();
    // Where in what was heard the prompt not yet answered begins.
    let mut from = 0;
    let (mut asked, mut retyped) = (false, false);
    let mut buf = [0u8; 512];
    let refused = loop {
        let n = match said.read(&mut buf) {
            Ok(0) | Err(_) => break false,
            Ok(n) => n,
        };
        heard.push_str(&String::from_utf8_lossy(&buf[..n]));
        let prompt = heard[from..].lines().last().unwrap_or_default();
        let prompt = prompt.trim_end().to_lowercase();
        if !(prompt.ends_with("password:") && heard.ends_with(' ')) {
            continue;
        }
        // "Current password:", or "(current) UNIX password:" of older PAM.
        let answer = if prompt.contains("current") {
            current
        } else {
            // "New password:", then "Retype new password:".
            let once = if prompt.contains("retype") {
                &mut retyped
            } else {
                &mut asked
            };
            if std::mem::replace(once, true) {
                break true;
            }
            new
        };
        // Each answer is written only once its prompt is there: what is
        // read before is all taken as one.
        if writeln!(input, "{answer}").is_err() {
            break false;
        }
        from = heard.len();
    };
    if refused {
        let _ = child.kill();
    }
    drop(input);
    let done = child.wait().map_err(|e| format!("passwd: {e}"))?;
    if done.success() && !refused {
        return Ok(());
    }
    // What it said last since the last answer that is not a prompt,
    // without its name before it.
    let why = heard[from..]
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.to_lowercase().ends_with("password:"))
        .rfind(|l| !l.ends_with("password unchanged"))
        .unwrap_or("passwd failed");
    let why = why.strip_prefix("passwd: ").unwrap_or(why);
    let why = why.strip_prefix("BAD PASSWORD: ").unwrap_or(why);
    Err(match why {
        // What pam_unix says when the current password is wrong.
        "Authentication token manipulation error" | "Authentication failure" => {
            crate::lang::tr!("The current password is wrong").to_owned()
        }
        why => why.to_owned(),
    })
}
