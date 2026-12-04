//! The words the lock shows, written in English where they are used
//! (`tr!("Password")`) and in Chinese here, by the English, which the
//! compiler looks for (`oriel-ui-i18n`, which has the words of several
//! programs itself).

pub use oriel_ui_i18n::{Msg, tr};

pub const WORDS: &[Msg] = oriel_ui_i18n::words! {
    "Checking…" => "正在验证…",
    "Incorrect password" => "密码不正确",
    "Too many attempts" => "尝试次数过多",
    "Could not check: %1" => "无法验证：%1",
    "Caps Lock is on" => "大写锁定已打开",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_is_used_and_told_once() {
        let source = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        let wrong = oriel_ui_i18n::check(WORDS, source.as_ref());
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
