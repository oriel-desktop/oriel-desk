//! Whether a password is the user's: PAM, as logging in at a console asks
//! (the service `login`, as the system has it), the user being whoever
//! runs this. PAM is opened when it is first needed (`libpam.so.0`, by
//! `dlopen`), so that building needs no headers of it and a system
//! without it says so when a password is checked rather than at start.
//!
//! Checking blocks, for as long as PAM waits after a wrong password, so
//! it is done on another thread (`check` is called there).

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::OnceLock;

/// What came of checking a password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Right,
    /// Not the password, with what PAM said of it if anything.
    Wrong(Option<String>),
    /// Too many tries: the account is kept closed for a while.
    TooMany(Option<String>),
    /// It could not be checked at all.
    Failed(String),
}

// What `security/pam_appl.h` says, as far as is needed.
const PAM_SUCCESS: c_int = 0;
const PAM_BUF_ERR: c_int = 5;
const PAM_CONV_ERR: c_int = 19;
const PAM_AUTH_ERR: c_int = 7;
const PAM_MAXTRIES: c_int = 11;
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_ERROR_MSG: c_int = 3;

#[repr(C)]
struct Message {
    style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct Response {
    resp: *mut c_char,
    retcode: c_int,
}

type Converse =
    unsafe extern "C" fn(c_int, *mut *const Message, *mut *mut Response, *mut c_void) -> c_int;

#[repr(C)]
struct Conv {
    conv: Converse,
    data: *mut c_void,
}

type Start =
    unsafe extern "C" fn(*const c_char, *const c_char, *const Conv, *mut *mut c_void) -> c_int;
type Authenticate = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type End = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
type Strerror = unsafe extern "C" fn(*mut c_void, c_int) -> *const c_char;

struct Pam {
    start: Start,
    authenticate: Authenticate,
    end: End,
    strerror: Strerror,
}

/// PAM's functions, found once.
fn pam() -> Result<&'static Pam, String> {
    static PAM: OnceLock<Result<Pam, String>> = OnceLock::new();
    PAM.get_or_init(|| {
        // SAFETY: opening a library and looking up functions whose types
        // are those `pam_appl.h` gives them; it is never closed.
        unsafe {
            let lib = libc::dlopen(c"libpam.so.0".as_ptr(), libc::RTLD_NOW);
            if lib.is_null() {
                return Err("libpam.so.0 is not there".into());
            }
            let find = |name: &CStr| {
                let f = libc::dlsym(lib, name.as_ptr());
                (!f.is_null()).then_some(f)
            };
            let missing = || "libpam.so.0 lacks a function".to_string();
            Ok(Pam {
                start: std::mem::transmute::<*mut c_void, Start>(
                    find(c"pam_start").ok_or_else(missing)?,
                ),
                authenticate: std::mem::transmute::<*mut c_void, Authenticate>(
                    find(c"pam_authenticate").ok_or_else(missing)?,
                ),
                end: std::mem::transmute::<*mut c_void, End>(find(c"pam_end").ok_or_else(missing)?),
                strerror: std::mem::transmute::<*mut c_void, Strerror>(
                    find(c"pam_strerror").ok_or_else(missing)?,
                ),
            })
        }
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// What the conversation is given: the password, and what PAM said was
/// wrong, kept for the outcome.
struct Talk {
    password: CString,
    said: Option<String>,
}

/// PAM asks, and is answered: the password for whatever it asks for (it
/// asks only for that, the user being known), and what it says of an
/// error is kept.
unsafe extern "C" fn converse(
    n: c_int,
    messages: *mut *const Message,
    responses: *mut *mut Response,
    data: *mut c_void,
) -> c_int {
    if n <= 0 || messages.is_null() || responses.is_null() || data.is_null() {
        return PAM_CONV_ERR;
    }
    // SAFETY: what PAM gives: `n` messages, each by its pointer (as
    // Linux-PAM has them), and `data` the `Talk` given to `pam_start`,
    // alive while it runs. What is answered is PAM's to free, so it is
    // made with `calloc` and `strdup`.
    unsafe {
        let talk = &mut *(data as *mut Talk);
        let answers = libc::calloc(n as usize, size_of::<Response>()) as *mut Response;
        if answers.is_null() {
            return PAM_BUF_ERR;
        }
        for i in 0..n as usize {
            let m = &**messages.add(i);
            match m.style {
                PAM_PROMPT_ECHO_OFF | PAM_PROMPT_ECHO_ON => {
                    (*answers.add(i)).resp = libc::strdup(talk.password.as_ptr());
                }
                PAM_ERROR_MSG if !m.msg.is_null() => {
                    let said = CStr::from_ptr(m.msg).to_string_lossy().trim().to_owned();
                    if !said.is_empty() {
                        talk.said = Some(said);
                    }
                }
                _ => {}
            }
        }
        *responses = answers;
    }
    PAM_SUCCESS
}

/// The user's account as the system has it: its name, and its comment.
fn account() -> Option<(String, String)> {
    // SAFETY: `getpwuid_r` into a record and buffer of our own, read
    // while the buffer is there.
    unsafe {
        let mut record: libc::passwd = std::mem::zeroed();
        let mut buf = vec![0 as c_char; 4096];
        let mut found = std::ptr::null_mut();
        libc::getpwuid_r(
            libc::getuid(),
            &mut record,
            buf.as_mut_ptr(),
            buf.len(),
            &mut found,
        );
        if found.is_null() || record.pw_name.is_null() {
            return None;
        }
        let read = |p: *const c_char| match p.is_null() {
            true => String::new(),
            false => CStr::from_ptr(p).to_string_lossy().into_owned(),
        };
        Some((read(record.pw_name), read(record.pw_gecos)))
    }
}

/// The name the user goes by: the first part of the account's comment,
/// else the account's name.
pub fn full_name() -> Option<String> {
    let (name, gecos) = account()?;
    let full = gecos
        .split(',')
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned();
    Some(if full.is_empty() { name } else { full })
}

/// Checks `password`, which is wiped once it is.
pub fn check(password: String) -> Outcome {
    let pam = match pam() {
        Ok(pam) => pam,
        Err(e) => return Outcome::Failed(e),
    };
    let Some(user) = account().and_then(|(u, _)| CString::new(u).ok()) else {
        return Outcome::Failed("who the user is is not known".into());
    };
    let mut bytes = password.into_bytes();
    let password = CString::new(bytes.clone()).unwrap_or_default();
    wipe(&mut bytes);
    let mut talk = Talk {
        password,
        said: None,
    };
    let conv = Conv {
        conv: converse,
        data: &mut talk as *mut Talk as *mut c_void,
    };
    let mut handle = std::ptr::null_mut();
    // SAFETY: PAM's own functions, given what they ask for; `talk` and
    // `conv` outlive the handle, which is ended here.
    let (status, why) = unsafe {
        let started = (pam.start)(c"login".as_ptr(), user.as_ptr(), &conv, &mut handle);
        if started != PAM_SUCCESS {
            return Outcome::Failed(format!("PAM would not start ({started})"));
        }
        let status = (pam.authenticate)(handle, 0);
        let why = (pam.strerror)(handle, status);
        let why = (!why.is_null()).then(|| CStr::from_ptr(why).to_string_lossy().into_owned());
        (pam.end)(handle, status);
        (status, why)
    };
    let mut kept = std::mem::take(&mut talk.password).into_bytes();
    wipe(&mut kept);
    match status {
        PAM_SUCCESS => Outcome::Right,
        PAM_AUTH_ERR => Outcome::Wrong(talk.said),
        PAM_MAXTRIES => Outcome::TooMany(talk.said),
        _ => Outcome::Failed(talk.said.or(why).unwrap_or_else(|| status.to_string())),
    }
}

/// Writes over what a password was kept in, so that it is not left in
/// memory once it is let go of.
fn wipe(bytes: &mut [u8]) {
    for b in bytes.iter_mut() {
        // SAFETY: a byte of the slice; volatile, so it is not left out
        // for never being read again.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
}
