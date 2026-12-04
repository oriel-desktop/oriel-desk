//! The words the questions are put in, written in English where they are used
//! (`tr!("Allow")`) and in Chinese here, by the English, which the
//! compiler looks for (`oriel-ui-i18n`, which has the words of several
//! programs itself).

pub use oriel_ui_i18n::{Msg, tr};

pub const WORDS: &[Msg] = oriel_ui_i18n::words! {
    " and " => "和",
    "%1 wants a picture of the screen" => "%1 想要截取屏幕",
    "%1 wants to change the wallpaper" => "%1 想要更换壁纸",
    "%1 wants to control this computer" => "%1 想要控制这台电脑",
    "%1 wants to pick a colour" => "%1 想要取色",
    "%1 wants to see your screen" => "%1 想要查看你的屏幕",
    "An application" => "一个应用",
    "Choose a screen or a window it may see." => "选择让它看到的一块屏幕或一个窗口。",
    "Choose the screen it may see." => "选择让它看到的屏幕。",
    "Choose the window it may see." => "选择让它看到的窗口。",
    "Choose what it may see." => "选择让它看到哪些。",
    "Click a window or drag to choose an area · Enter for the whole screen · Esc to cancel" => "点击一个窗口或拖动选择区域 · 回车截取整块屏幕 · Esc 取消",
    "Click a window · Esc to cancel" => "点击一个窗口 · Esc 取消",
    "Click to pick a colour · Esc to cancel" => "点击取色 · Esc 取消",
    "Deny" => "拒绝",
    "Don't ask again" => "以后不再询问",
    "Don't ask again while it runs" => "它退出前不再询问",
    "It can use %1 as you do, and see what you choose, until you stop it." => "它可以像你一样使用%1，并看到你选的画面，直到你结束它。",
    "It can use %1 as you do, until you stop it." => "它可以像你一样使用%1，直到你结束它。",
    "Screens" => "屏幕",
    "Set Wallpaper" => "设为壁纸",
    "Share" => "共享",
    "the desktop" => "桌面",
    "the desktop and the lock screen" => "桌面和锁屏",
    "the keyboard" => "键盘",
    "the lock screen" => "锁屏",
    "the pointer" => "鼠标指针",
    "the touchscreen" => "触摸屏",
    "This picture is to be shown on %1." => "这张图片将显示在%1上。",
    "Untitled" => "无标题",
    "Windows" => "窗口",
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
