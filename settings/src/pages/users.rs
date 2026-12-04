//! The user's own account: the name shown for it and its picture, which
//! AccountsService keeps and lets the user change unasked, and its
//! password, changed by the system's `passwd`. What only an administrator
//! may change (the account's kind, logging in by itself, other users) is
//! shown faintly: polkit would ask for an administrator's password, and
//! nothing in the desktop can ask yet.

use std::sync::Arc;
use std::time::Duration;

use oriel_ui::*;
use oriel_ui_widgets::*;

use super::appearance::{find, pictures_dir};
use crate::kit::{self, by, card, fact, line, look, section};
use crate::lang::{Msg, msg, tr};
use crate::machine::accounts::{self, Account};
use crate::system::{self, poll};

/// The largest picture AccountsService takes.
const LARGEST: u64 = 1 << 20;

fn account() -> Option<Account> {
    accounts::mine().ok()
}

/// The pictures an account may take: the faces the system has, and the
/// small enough ones in the Pictures folder itself.
fn pictures() -> Vec<String> {
    let mut all = Vec::new();
    for dir in system::data_dirs() {
        find(&dir.join("pixmaps/faces"), true, &mut all);
    }
    let mut own = Vec::new();
    find(&pictures_dir(&system::home()), false, &mut own);
    own.retain(|p| std::fs::metadata(p).is_ok_and(|m| m.len() <= LARGEST));
    all.extend(own);
    let mut seen = std::collections::HashSet::new();
    all.retain(|p| seen.insert(p.clone()));
    all
}

/// A round picture of `size`, or the first letter of the name on the
/// accent's tint while there is none.
fn face(picture: Memo<Option<Arc<[u8]>>>, name: Memo<String>, size: f32) -> El {
    div()
        .size(size, size)
        .no_shrink()
        .radius(size / 2.0)
        .clip()
        .center()
        .background(by(|l| l.accent_subtle))
        .child(dynamic(move || match picture.get() {
            Some(bytes) => image(Image::bytes(bytes))
                .size(part(1.0), part(1.0))
                .cover()
                .any(),
            None => {
                let letter: Option<String> =
                    name.with(|n| n.chars().next().map(|c| c.to_uppercase().collect()));
                text(letter.unwrap_or_default())
                    .font_size(size * 0.42)
                    .font_weight(kit::SEMIBOLD)
                    .color(by(|l| l.accent_text))
                    .any()
            }
        }))
        .any()
}

pub fn page() -> El {
    let (known, again) = poll(Duration::from_secs(3), account);
    let mine = memo(move || known.get().flatten());
    let gone = memo(move || known.with(|k| matches!(k, Some(None))));
    let path = move || mine.with_untracked(|a| a.as_ref().map(|a| a.path.clone()));
    let user = memo(move || mine.with(|a| a.as_ref().map(|a| a.user.clone()).unwrap_or_default()));
    let real = memo(move || mine.with(|a| a.as_ref().map(|a| a.real.clone()).unwrap_or_default()));
    let shown = memo(move || {
        let r = real.get();
        if r.trim().is_empty() { user.get() } else { r }
    });
    let picture = memo(move || mine.with(|a| a.as_ref().and_then(|a| a.picture.clone())));
    let admin = move || mine.with(|a| a.as_ref().is_some_and(|a| a.admin));
    let automatic = move || mine.with(|a| a.as_ref().is_some_and(|a| a.automatic));
    // What went wrong with the last change of the name or the picture.
    let failed = signal(None::<String>);
    let done = move |r: Result<(), String>| {
        failed.set(r.err());
        again.update(|n| *n += 1);
    };

    // The name as typed, until applied; again the one set whenever that
    // changes.
    let typed = signal(String::new());
    effect(move || typed.set(real.get()));
    let rename = move || {
        let Some(path) = path() else { return };
        let name = typed.get_untracked().trim().to_owned();
        background(move || accounts::set_name(&path, &name), done);
    };
    let take = move |file: String| {
        let Some(path) = path() else { return };
        background(move || accounts::set_picture(&path, &file), done);
    };

    let found = signal(None::<Vec<String>>);
    background(pictures, move |p| found.set(Some(p)));
    let tile = move |file: String| {
        let name = std::path::Path::new(&file)
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        div().padding(4.0).center().child(
            div()
                .size(64.0, 64.0)
                .radius(32.0)
                .clip()
                .border(2.0, Color::TRANSPARENT)
                .hover(|l| l.border_color(look().accent))
                .tooltip(name)
                .on_click({
                    let file = file.clone();
                    move |_| take(file.clone())
                })
                .child(image(Image::file(&file)).size(part(1.0), part(1.0)).cover()),
        )
    };

    kit::page()
        .child(super::away(
            move || gone.get(),
            msg!("AccountsService is not running"),
            msg!("The account can be neither read nor changed without it"),
        ))
        .child(
            row()
                .items_center()
                .gap(16.0)
                .child(face(picture, shown, 64.0))
                .child(
                    col()
                        .gap(2.0)
                        .child(kit::page_title(move || shown.get()))
                        .child(kit::row_desc(move || {
                            if mine.with(Option::is_none) {
                                return String::new();
                            }
                            let kind = if admin() { tr!("Administrator") } else { tr!("Standard user") };
                            format!("{} · {kind}", user.get())
                        })),
                ),
        )
        .child(show(
            move || failed.with(Option::is_some),
            move || {
                text(move || {
                    let why = failed.get().unwrap_or_default();
                    format!("{}: {why}", tr!("Could not save"))
                })
                .font_size(13.0)
                .color(by(|l| l.danger))
            },
        ))
        .child(
            section(tr!("Account")).child(
                card()
                    .child(
                        line(tr!("Full name"))
                            .desc(tr!("Shown for the account instead of the user name"))
                            .disabled(move || mine.with(Option::is_none))
                            .below(
                                row()
                                    .items_center()
                                    .gap(8.0)
                                    .child(
                                        text_field(typed)
                                            .placeholder(move || user.get())
                                            .on_change(move |v| typed.set(v))
                                            .on_submit(rename)
                                            .el()
                                            .grow(),
                                    )
                                    .child(
                                        button(tr!("Apply"))
                                            .primary()
                                            .disabled(move || typed.get().trim() == real.get().trim())
                                            .on_click(rename),
                                    ),
                            ),
                    )
                    .child(fact(tr!("User name"), move || user.get())),
            ),
        )
        .child(
            section(tr!("Account picture"))
                .child(kit::note(tr!("The system's pictures for accounts, and those of up to 1 MiB in your Pictures folder")))
                .child(
                    card()
                        .padding(8.0)
                        .disabled(move || mine.with(Option::is_none))
                        .child(dynamic(move || {
                            let Some(found) = found.get() else {
                                return text(tr!("Looking for pictures…"))
                                    .color(by(|l| l.text2))
                                    .padding(8.0)
                                    .any();
                            };
                            if found.is_empty() {
                                return text(tr!("No pictures found"))
                                    .color(by(|l| l.text2))
                                    .padding(8.0)
                                    .any();
                            }
                            grid()
                                .columns(Tracks::fill(Track::fr(1.0).at_least(80.0)))
                                .focus_group(FocusGroup::grid())
                                .children(found.into_iter().map(tile))
                                .any()
                        })),
                )
                .child(show(
                    move || picture.with(Option::is_some),
                    move || {
                        row().child(
                            button(tr!("Remove the picture")).on_click(move || take(String::new())),
                        )
                    },
                )),
        )
        .child(password(move || mine.with(Option::is_none)))
        .child(
            section(tr!("Administration"))
                .child(kit::note(tr!("Changing these needs an administrator's password, which the desktop cannot ask for yet")))
                .child(
                    card()
                        .child(
                            fact(tr!("Account type"), move || {
                                if admin() { tr!("Administrator") } else { tr!("Standard user") }.to_owned()
                            })
                            .disabled(true),
                        )
                        .child(
                            line(tr!("Log in automatically"))
                                .desc(tr!("Without asking for the password when the machine starts"))
                                .trailing(switch(automatic).disabled(true))
                                .disabled(true),
                        )
                        .child(
                            line(tr!("Other users"))
                                .desc(tr!("Adding and removing accounts"))
                                .disabled(true),
                        ),
                ),
        )
        .any()
}

/// The password, changed in its row: the current one, then the new one
/// twice.
fn password(off: impl Fn() -> bool + 'static) -> El {
    let open = signal(false);
    let current = signal(String::new());
    let new = signal(String::new());
    let again = signal(String::new());
    let busy = signal(false);
    // What `passwd` said against it, or that it was changed.
    let said = signal(None::<Result<(), String>>);
    let differ = move || !again.with(String::is_empty) && new.get() != again.get();
    let ready = move || {
        !busy.get()
            && !current.with(String::is_empty)
            && !new.with(String::is_empty)
            && new.get() == again.get()
    };
    let back = signal(false);
    // Away from the fields, the focus is the button's that opened them.
    let close = move || {
        back.set(true);
        open.set(false);
        for s in [current, new, again] {
            s.set(String::new());
        }
    };
    let change = move || {
        if !ready() {
            return;
        }
        busy.set(true);
        let (c, n) = (current.get_untracked(), new.get_untracked());
        background(
            move || system::change_password(&c, &n),
            move |r| {
                busy.set(false);
                if r.is_ok() {
                    close();
                }
                said.set(Some(r));
            },
        );
    };
    let field = move |value: Signal<String>, hint: Msg| {
        text_field(value)
            .password(true)
            .placeholder(hint.text())
            .on_change(move |v| value.set(v))
            .on_submit(change)
    };
    section(tr!("Password"))
        .child(
            card().child(
                line(tr!("Password"))
                    .desc_colored(
                        move || match said.get() {
                            Some(Ok(())) => tr!("The password was changed").to_owned(),
                            Some(Err(why)) => why,
                            None => {
                                tr!("Asked for when logging in and unlocking the screen").to_owned()
                            }
                        },
                        move || match said.with(|s| matches!(s, Some(Err(_)))) {
                            true => look().danger,
                            false => look().text2,
                        },
                    )
                    .disabled(off)
                    .trailing(show(
                        move || !open.get(),
                        move || {
                            let b = button(tr!("Change…"))
                                .on_click(move || {
                                    back.set(false);
                                    said.set(None);
                                    open.set(true);
                                })
                                .el();
                            if back.get_untracked() {
                                b.autofocus()
                            } else {
                                b
                            }
                        },
                    ))
                    .on_close(close)
                    .below_when(
                        move || open.get(),
                        move || {
                            col()
                                .gap(8.0)
                                .child(
                                    field(current, msg!("Current password"))
                                        .autofocus()
                                        .el()
                                        .w(240.0),
                                )
                                .child(field(new, msg!("New password")).el().w(240.0))
                                .child(field(again, msg!("The new password again")).el().w(240.0))
                                .child(show(differ, || {
                                    text(tr!("The new passwords are not the same"))
                                        .font_size(12.0)
                                        .color(by(|l| l.danger))
                                }))
                                .child(
                                    row()
                                        .gap(8.0)
                                        .child(button(tr!("Cancel")).on_click(close))
                                        .child(
                                            button(move || {
                                                if busy.get() {
                                                    tr!("Changing…")
                                                } else {
                                                    tr!("Change")
                                                }
                                                .to_owned()
                                            })
                                            .primary()
                                            .disabled(move || !ready())
                                            .on_click(change),
                                        ),
                                )
                                .any()
                        },
                    ),
            ),
        )
        .any()
}
