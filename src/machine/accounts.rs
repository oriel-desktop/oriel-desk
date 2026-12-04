//! The user's own account, as AccountsService keeps it: the name shown
//! for it and its picture, which the user may change without being asked
//! for a password, and whether it is an administrator's. Everything else
//! it can change (other users, the account's kind, logging in by itself)
//! wants polkit to ask for an administrator's password, which nothing in
//! the desktop can yet.

use std::os::unix::fs::MetadataExt;
use std::sync::Arc;

use zbus::zvariant::OwnedObjectPath;

use super::bus;

const ACCOUNTS: &str = "org.freedesktop.Accounts";
const USER: &str = "org.freedesktop.Accounts.User";

/// What is known of the account.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Account {
    /// Its object, which what is changed is told to.
    pub path: String,
    pub user: String,
    /// The name shown for it; often empty, or the user name again.
    pub real: String,
    /// Its picture's bytes, if it has one: AccountsService keeps it in a
    /// file whose name stays the same when it changes.
    pub picture: Option<Arc<[u8]>>,
    pub admin: bool,
    pub automatic: bool,
}

/// The account this program runs as, if AccountsService is there.
pub fn mine() -> Result<Account, String> {
    // The user this process is, without libc: the owner of its own
    // directory in /proc.
    let uid = std::fs::metadata("/proc/self")
        .map_err(|e| e.to_string())?
        .uid();
    let path: OwnedObjectPath = bus::call(
        ACCOUNTS,
        "/org/freedesktop/Accounts",
        ACCOUNTS,
        "FindUserById",
        &(i64::from(uid),),
    )?;
    let p = bus::properties(ACCOUNTS, path.as_str(), USER)?;
    let icon = p.string("IconFile");
    Ok(Account {
        path: path.to_string(),
        user: p.string("UserName"),
        real: p.string("RealName"),
        picture: (!icon.is_empty())
            .then(|| std::fs::read(&icon).ok())
            .flatten()
            .map(Into::into),
        admin: p.get::<i32>("AccountType") == Some(1),
        automatic: p.flag("AutomaticLogin"),
    })
}

pub fn set_name(path: &str, name: &str) -> Result<(), String> {
    bus::tell(ACCOUNTS, path, USER, "SetRealName", &(name,))
}

/// Gives the account the picture in `file`, which AccountsService copies
/// (if it is no larger than 1 MiB); an empty one takes it away.
pub fn set_picture(path: &str, file: &str) -> Result<(), String> {
    bus::tell(ACCOUNTS, path, USER, "SetIconFile", &(file,))
}
