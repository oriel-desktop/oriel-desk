//! librime, which turns what is typed into Chinese.
//!
//! librime exports one function of its own, `rime_get_api`, which hands
//! out a table of function pointers; the structs below follow
//! `rime_api.h` field by field, since the table is read through them.
//! Only the start of the table is written out, as far as the last
//! function used here: it is only ever read, so what follows does not
//! matter.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::ptr;

type Bool = c_int;
type SessionId = usize;

/// Where librime keeps its data and how it calls itself, given before
/// it is started.
#[repr(C)]
struct Traits {
    data_size: c_int,
    shared_data_dir: *const c_char,
    user_data_dir: *const c_char,
    distribution_name: *const c_char,
    distribution_code_name: *const c_char,
    distribution_version: *const c_char,
    app_name: *const c_char,
    modules: *const *const c_char,
    min_log_level: c_int,
    log_dir: *const c_char,
    prebuilt_data_dir: *const c_char,
    staging_dir: *const c_char,
}

#[repr(C)]
struct Composition {
    length: c_int,
    cursor_pos: c_int,
    sel_start: c_int,
    sel_end: c_int,
    preedit: *mut c_char,
}

#[repr(C)]
struct RawCandidate {
    text: *mut c_char,
    comment: *mut c_char,
    reserved: *mut c_void,
}

#[repr(C)]
struct Menu {
    page_size: c_int,
    page_no: c_int,
    is_last_page: Bool,
    highlighted_candidate_index: c_int,
    num_candidates: c_int,
    candidates: *mut RawCandidate,
    select_keys: *mut c_char,
}

#[repr(C)]
struct Commit {
    data_size: c_int,
    text: *mut c_char,
}

#[repr(C)]
struct RawContext {
    data_size: c_int,
    composition: Composition,
    menu: Menu,
    commit_text_preview: *mut c_char,
    select_labels: *mut *mut c_char,
}

/// What a function of the table is when it is not used here.
type Unused = Option<unsafe extern "C" fn()>;

#[repr(C)]
struct Api {
    data_size: c_int,
    setup: unsafe extern "C" fn(*mut Traits),
    set_notification_handler: Unused,
    initialize: unsafe extern "C" fn(*mut Traits),
    finalize: unsafe extern "C" fn(),
    start_maintenance: unsafe extern "C" fn(Bool) -> Bool,
    is_maintenance_mode: Unused,
    join_maintenance_thread: unsafe extern "C" fn(),
    deployer_initialize: Unused,
    prebuild: Unused,
    deploy: Unused,
    deploy_schema: Unused,
    deploy_config_file: Unused,
    sync_user_data: Unused,
    create_session: unsafe extern "C" fn() -> SessionId,
    find_session: unsafe extern "C" fn(SessionId) -> Bool,
    destroy_session: unsafe extern "C" fn(SessionId) -> Bool,
    cleanup_stale_sessions: Unused,
    cleanup_all_sessions: Unused,
    process_key: unsafe extern "C" fn(SessionId, c_int, c_int) -> Bool,
    commit_composition: Unused,
    clear_composition: unsafe extern "C" fn(SessionId),
    get_commit: unsafe extern "C" fn(SessionId, *mut Commit) -> Bool,
    free_commit: unsafe extern "C" fn(*mut Commit) -> Bool,
    get_context: unsafe extern "C" fn(SessionId, *mut RawContext) -> Bool,
    free_context: unsafe extern "C" fn(*mut RawContext) -> Bool,
    get_status: unsafe extern "C" fn(SessionId, *mut RawStatus) -> Bool,
    free_status: unsafe extern "C" fn(*mut RawStatus) -> Bool,
    /// From `set_option` to `register_module`.
    _options_to_modules: [Unused; 22],
    find_module: unsafe extern "C" fn(*const c_char) -> *mut Module,
    /// From `run_task` to `set_caret_pos`.
    _tasks_to_caret: [Unused; 24],
    select_candidate_on_current_page: unsafe extern "C" fn(SessionId, usize) -> Bool,
    candidate_list_begin: unsafe extern "C" fn(SessionId, *mut CandidateIterator) -> Bool,
    candidate_list_next: unsafe extern "C" fn(*mut CandidateIterator) -> Bool,
    candidate_list_end: unsafe extern "C" fn(*mut CandidateIterator),
    /// From `user_config_open` to `delete_candidate`.
    _user_config_to_delete: [Unused; 9],
    /// Only in librime 1.8 and later.
    delete_candidate_on_current_page: unsafe extern "C" fn(SessionId, usize) -> Bool,
    /// From `get_state_label_abbreviated` to `highlight_candidate`.
    _labels_to_highlight: [Unused; 8],
    /// Only in librime 1.9 and later.
    highlight_candidate_on_current_page: unsafe extern "C" fn(SessionId, usize) -> Bool,
    /// Only in librime 1.9 and later.
    change_page: unsafe extern "C" fn(SessionId, Bool) -> Bool,
}

#[repr(C)]
struct RawStatus {
    data_size: c_int,
    schema_id: *mut c_char,
    schema_name: *mut c_char,
    is_disabled: Bool,
    is_composing: Bool,
    is_ascii_mode: Bool,
    is_full_shape: Bool,
    is_simplified: Bool,
    is_traditional: Bool,
    is_ascii_punct: Bool,
}

#[repr(C)]
struct CandidateIterator {
    ptr: *mut c_void,
    index: c_int,
    candidate: RawCandidate,
}

#[repr(C)]
struct Module {
    data_size: c_int,
    module_name: *const c_char,
    initialize: Unused,
    finalize: Unused,
    get_api: unsafe extern "C" fn() -> *const Levers,
}

/// The part of librime that changes its settings as a user would, by
/// writing patches to the files of the user's directory.
#[repr(C)]
struct Levers {
    data_size: c_int,
    custom_settings_init: unsafe extern "C" fn(*const c_char, *const c_char) -> *mut c_void,
    custom_settings_destroy: unsafe extern "C" fn(*mut c_void),
    load_settings: unsafe extern "C" fn(*mut c_void) -> Bool,
    save_settings: unsafe extern "C" fn(*mut c_void) -> Bool,
    customize_bool: Unused,
    customize_int: unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> Bool,
}

#[link(name = "rime")]
unsafe extern "C" {
    fn rime_get_api() -> *const Api;
}

/// The modifiers librime is told of with a key, as X names them.
pub mod mask {
    pub const SHIFT: u32 = 1 << 0;
    pub const LOCK: u32 = 1 << 1;
    pub const CONTROL: u32 = 1 << 2;
    pub const ALT: u32 = 1 << 3;
    pub const SUPER: u32 = 1 << 26;
    /// The key is let go of rather than pressed.
    pub const RELEASE: u32 = 1 << 30;
}

/// One of the words librime offers for what was typed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Candidate {
    /// What is pressed to choose it.
    pub label: String,
    pub text: String,
    /// What librime says beside it, such as the spelling.
    pub comment: String,
}

/// Which way librime is: composing or letting letters through, and with
/// which schema.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub ascii: bool,
    pub schema_id: String,
    pub schema_name: String,
}

/// What is being composed, and what librime offers for it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Context {
    /// What was typed so far, as librime shows it.
    pub preedit: String,
    /// Where in it the cursor is, in bytes.
    pub cursor: usize,
    /// The candidates of the page shown.
    pub candidates: Vec<Candidate>,
    pub highlighted: usize,
    /// What Space would put into the field.
    pub preview: String,
    /// Which page is shown, from 0, and whether it is the last.
    pub page: usize,
    pub last_page: bool,
}

/// librime, with the one session there is while it is started: each text
/// field is composed into in turn, never two at once.
pub struct Rime {
    api: &'static Api,
    session: SessionId,
    /// What librime was set up with, kept to start it again with.
    setup: Setup,
}

/// The traits librime was set up with, and the strings they point into.
struct Setup {
    traits: Traits,
    _shared: CString,
    _user: CString,
    user_dir: PathBuf,
}

/// How many words a page has where neither the user nor a schema says,
/// as librime's own `default.yaml` has it.
const DEFAULT_PAGE_SIZE: u32 = 5;

/// A string librime owns, copied; empty where there is none.
unsafe fn string(text: *const c_char) -> String {
    match text.is_null() {
        true => String::new(),
        false => unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned(),
    }
}

/// How large librime takes a struct to be that it fills in: all of it
/// after the field that says so.
fn data_size<T>() -> c_int {
    (size_of::<T>() - size_of::<c_int>()) as c_int
}

impl Rime {
    /// Sets librime up, not started yet, with the dictionaries and schemas
    /// that come with it in `shared`, and the user's own in `user`.
    pub fn new(shared: &Path, user: &Path) -> Result<Rime, String> {
        let api = unsafe { rime_get_api().as_ref() }.ok_or("librime has no API")?;
        let path = |path: &Path| CString::new(path.as_os_str().as_encoded_bytes());
        let shared = path(shared).map_err(|err| err.to_string())?;
        let user_dir = user.to_path_buf();
        let user = path(user).map_err(|err| err.to_string())?;
        let traits = Traits {
            data_size: data_size::<Traits>(),
            shared_data_dir: shared.as_ptr(),
            user_data_dir: user.as_ptr(),
            distribution_name: c"oriel-im".as_ptr(),
            distribution_code_name: c"oriel-im".as_ptr(),
            distribution_version: concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast(),
            app_name: c"rime.oriel-im".as_ptr(),
            modules: ptr::null(),
            // Warnings and worse, on stderr rather than in files.
            min_log_level: 1,
            log_dir: c"".as_ptr(),
            prebuilt_data_dir: ptr::null(),
            staging_dir: ptr::null(),
        };
        let mut rime = Rime {
            api,
            session: 0,
            setup: Setup {
                traits,
                _shared: shared,
                _user: user,
                user_dir,
            },
        };
        // Set up once only: it starts librime's logging, which may not be
        // started twice.
        unsafe { (api.setup)(&mut rime.setup.traits) };
        Ok(rime)
    }

    /// Starts librime, first bringing what is built from the schemas and
    /// dictionaries up to date where they changed, and makes the session.
    /// That can take a while the first time, and is waited for.
    ///
    /// With a `page_size`, the user's `default.custom.yaml` is patched to
    /// have it first, as a user would.
    pub fn start(&mut self, page_size: Option<u32>) -> Result<(), String> {
        let api = self.api;
        self.session = unsafe {
            (api.initialize)(&mut self.setup.traits);
            if let Some(size) = self.page_size_to_write(page_size)
                && patch_page_size(api, size)
            {
                let _ = std::fs::write(self.stamp(), size.to_string());
            }
            if (api.start_maintenance)(1) != 0 {
                (api.join_maintenance_thread)();
            }
            (api.create_session)()
        };
        if self.session == 0 {
            unsafe { (api.finalize)() };
            return Err("librime made no session".into());
        }
        Ok(())
    }

    /// Stops librime, which writes out what it learned and lets go of the
    /// user's dictionaries. What is being composed is lost.
    pub fn stop(&mut self) {
        unsafe {
            (self.api.destroy_session)(self.session);
            (self.api.finalize)();
        }
        self.session = 0;
    }

    /// Where the page size last written to `default.custom.yaml` is kept:
    /// it is written only when it changed, since librime rebuilds
    /// everything when that file is newer.
    fn stamp(&self) -> PathBuf {
        self.setup.user_dir.join("oriel-im.page_size")
    }

    /// The page size to write, if it is not what was written last. With
    /// none asked for, what librime has by itself stands, unless a size
    /// was written here before: that is put back to librime's own.
    fn page_size_to_write(&self, asked: Option<u32>) -> Option<u32> {
        let written = std::fs::read_to_string(self.stamp())
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok());
        let wanted = asked.or(written.map(|_| DEFAULT_PAGE_SIZE));
        wanted.filter(|&wanted| Some(wanted) != written)
    }

    /// Has a page `page_size` words long: when that is not what was
    /// written last, librime is started again, which waits for what is
    /// built to be built again. What is being composed is lost.
    pub fn set_page_size(&mut self, page_size: Option<u32>) -> Result<(), String> {
        if self.page_size_to_write(page_size).is_none() {
            return Ok(());
        }
        self.stop();
        self.start(page_size)
    }

    /// Whether the table of this librime reaches the function at
    /// `offset`: older ones end before the newer functions.
    fn has(&self, offset: usize) -> bool {
        offset + size_of::<usize>() <= self.api.data_size as usize + size_of::<c_int>()
    }

    /// The session, made again if librime let it go.
    fn session(&mut self) -> SessionId {
        if unsafe { (self.api.find_session)(self.session) } == 0 {
            self.session = unsafe { (self.api.create_session)() };
        }
        self.session
    }

    /// Hands librime a key, by its X keysym, with the modifiers held
    /// (and [`mask::RELEASE`] when it is let go of). Returns whether
    /// librime had a use for it.
    pub fn process_key(&mut self, keysym: u32, mask: u32) -> bool {
        let session = self.session();
        unsafe { (self.api.process_key)(session, keysym as c_int, mask as c_int) != 0 }
    }

    /// Text librime has finished composing, which goes into the field.
    pub fn take_commit(&mut self) -> Option<String> {
        let session = self.session();
        let mut commit = Commit {
            data_size: data_size::<Commit>(),
            text: ptr::null_mut(),
        };
        unsafe {
            if (self.api.get_commit)(session, &mut commit) == 0 {
                return None;
            }
            let text = string(commit.text);
            (self.api.free_commit)(&mut commit);
            Some(text).filter(|text| !text.is_empty())
        }
    }

    /// What is being composed; empty when nothing is.
    pub fn context(&mut self) -> Context {
        let session = self.session();
        let mut raw: RawContext = unsafe { std::mem::zeroed() };
        raw.data_size = data_size::<RawContext>();
        unsafe {
            if (self.api.get_context)(session, &mut raw) == 0 {
                return Context::default();
            }
            let context = read_context(&raw);
            (self.api.free_context)(&mut raw);
            context
        }
    }

    pub fn status(&mut self) -> Status {
        let session = self.session();
        let mut raw: RawStatus = unsafe { std::mem::zeroed() };
        raw.data_size = data_size::<RawStatus>();
        unsafe {
            if (self.api.get_status)(session, &mut raw) == 0 {
                return Status::default();
            }
            let status = Status {
                ascii: raw.is_ascii_mode != 0,
                schema_id: string(raw.schema_id),
                schema_name: string(raw.schema_name),
            };
            (self.api.free_status)(&mut raw);
            status
        }
    }

    /// Takes the candidate at `index` of the page shown.
    pub fn choose(&mut self, index: usize) {
        let session = self.session();
        unsafe { (self.api.select_candidate_on_current_page)(session, index) };
    }

    /// Forgets what was learned of the candidate at `index` of the page
    /// shown: a word of the dictionary goes back to where it was before
    /// it was ever chosen, and one the user made is gone.
    pub fn forget(&mut self, index: usize) {
        if !self.has(std::mem::offset_of!(Api, delete_candidate_on_current_page)) {
            return;
        }
        let session = self.session();
        unsafe { (self.api.delete_candidate_on_current_page)(session, index) };
    }

    /// Marks the candidate at `index` of the page shown as the one Space
    /// would take, without taking it.
    pub fn highlight(&mut self, index: usize) {
        if !self.has(std::mem::offset_of!(
            Api,
            highlight_candidate_on_current_page
        )) {
            return;
        }
        let session = self.session();
        unsafe { (self.api.highlight_candidate_on_current_page)(session, index) };
    }

    /// Turns to the page after, or before.
    pub fn turn_page(&mut self, backward: bool) {
        if !self.has(std::mem::offset_of!(Api, change_page)) {
            return;
        }
        let session = self.session();
        unsafe { (self.api.change_page)(session, backward as Bool) };
    }

    /// How many candidates there are on every page, counting no further
    /// than `most`: librime finds them as they are asked for, and there
    /// may be thousands.
    pub fn count_candidates(&mut self, most: usize) -> usize {
        let session = self.session();
        let mut iterator: CandidateIterator = unsafe { std::mem::zeroed() };
        let mut count = 0;
        unsafe {
            if (self.api.candidate_list_begin)(session, &mut iterator) == 0 {
                return 0;
            }
            while count < most && (self.api.candidate_list_next)(&mut iterator) != 0 {
                count += 1;
            }
            (self.api.candidate_list_end)(&mut iterator);
        }
        count
    }

    /// Drops what is being composed.
    pub fn clear(&mut self) {
        let session = self.session();
        unsafe { (self.api.clear_composition)(session) };
    }
}

unsafe fn read_context(raw: &RawContext) -> Context {
    let composition = &raw.composition;
    let preedit = unsafe { string(composition.preedit) };
    let cursor = (composition.cursor_pos.max(0) as usize).min(preedit.len());
    let menu = &raw.menu;
    let count = menu.num_candidates.max(0) as usize;
    let candidates = match menu.candidates.is_null() {
        true => &[][..],
        false => unsafe { std::slice::from_raw_parts(menu.candidates, count) },
    };
    let select_keys = unsafe { string(menu.select_keys) };
    let label = |index: usize| -> String {
        if !raw.select_labels.is_null() {
            let label = unsafe { *raw.select_labels.add(index) };
            if !label.is_null() {
                return unsafe { string(label) };
            }
        }
        match select_keys.chars().nth(index) {
            Some(key) => key.to_string(),
            None => ((index + 1) % 10).to_string(),
        }
    };
    let candidates = candidates
        .iter()
        .enumerate()
        .map(|(index, candidate)| Candidate {
            label: label(index),
            text: unsafe { string(candidate.text) },
            comment: unsafe { string(candidate.comment) },
        });
    Context {
        preedit,
        cursor,
        candidates: candidates.collect(),
        highlighted: menu.highlighted_candidate_index.max(0) as usize,
        preview: unsafe { string(raw.commit_text_preview) },
        page: menu.page_no.max(0) as usize,
        last_page: menu.is_last_page != 0,
    }
}

/// Patches `menu/page_size` into the user's `default.custom.yaml`, which
/// the maintenance that follows builds into the schemas. Returns whether
/// it was written.
unsafe fn patch_page_size(api: &Api, size: u32) -> bool {
    unsafe {
        let module = (api.find_module)(c"levers".as_ptr());
        let Some(levers) = module
            .as_ref()
            .and_then(|module| (module.get_api)().as_ref())
        else {
            eprintln!("oriel-im: librime has no levers; the page size is left as it is");
            return false;
        };
        let settings = (levers.custom_settings_init)(c"default".as_ptr(), c"oriel-im".as_ptr());
        if settings.is_null() {
            return false;
        }
        (levers.load_settings)(settings);
        (levers.customize_int)(settings, c"menu/page_size".as_ptr(), size as c_int);
        let saved = (levers.save_settings)(settings) != 0;
        if !saved {
            eprintln!("oriel-im: default.custom.yaml could not be written");
        }
        (levers.custom_settings_destroy)(settings);
        saved
    }
}

impl Drop for Rime {
    fn drop(&mut self) {
        unsafe {
            (self.api.destroy_session)(self.session);
            (self.api.finalize)();
        }
    }
}
