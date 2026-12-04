//! The words the window shows, written in English where they are used
//! (`tr!("Sent")`) and in Chinese here, by the English, which the
//! compiler looks for (`oriel-ui-i18n`, which has the words of several
//! programs itself).

pub use oriel_ui_i18n::{Msg, msg, tr};

pub const WORDS: &[Msg] = oriel_ui_i18n::words! {
    "%1 items" => "%1 项",
    "A folder, with all that is in it" => "文件夹，连同其中所有文件",
    "Car" => "汽车",
    "Clear" => "清除",
    "Device" => "设备",
    "Drop files or folders here" => "把文件或文件夹拖到这里",
    "sent" | "Declined" => "对方已拒绝",
    "Failed: %1" => "失败：%1",
    "Foldable phone" => "折叠屏手机",
    "Headset" => "耳机",
    "Laptop" => "笔记本电脑",
    "Looking for devices nearby…" => "正在寻找附近的设备…",
    "Nearby Share stopped" => "附近分享已停止",
    "On the other device, open Quick Share and let everyone nearby see it. Both have to be on the same network." => "在对方设备上打开快速分享，并设为对附近所有人可见。两台设备要连在同一个网络。",
    "Or type text or a link to send" => "或者输入要发送的文字或链接",
    "Phone" => "手机",
    "Send" => "发送",
    "Sending… %1%" => "正在发送… %1%",
    "Start the oriel-share service to send to devices nearby" => "启动 oriel-share 服务后才能发送到附近的设备",
    "Tablet" => "平板电脑",
    "This network cannot be searched, so other devices may not be found." => "无法在这个网络里搜索，可能找不到其他设备。",
    "To" => "发送到",
    "Waiting for them to accept" => "等待对方接受",
    "Waiting for them to accept · PIN %1" => "等待对方接受 · PIN %1",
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
