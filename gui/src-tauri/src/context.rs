//! 上下文感知:按下快捷键时告诉服务端「光标在哪个应用、前面写着什么」,识别和整理拿它判断
//! 同音字、人名和术语怎么写(前文提过「石枫」,这句的 shí fēng 就写成石枫)。
//!
//! 服务端见 services/dictation_context.py,设计和后面几步见 docs/context-and-alternatives.md。
//! 现在发的是:
//!
//! - 前台应用名和窗口标题;
//! - 本应用最近输进**同一个窗口**(应用名 + 标题相同)的几句,当作「光标前的文字」。不依赖任何
//!   读别的应用文字的系统接口,微信这类读不到文字的应用也能用。以后读到光标前后的真实文字时
//!   换成那个(`source` 从 `history` 变成 `caret`)。
//!
//! 设置里「上下文感知」关掉就什么都不发。只发给自己配的识别服务;服务端日志只记长度。

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

/// 最近输进去的几句,多久以内的还算「前文」。
pub const RECENT_WINDOW: Duration = Duration::from_secs(10 * 60);
/// 同一个窗口最多拿最近几句。
pub const RECENT_PER_WINDOW: usize = 3;
/// 一共记多少句(各个窗口加起来),再多就丢最早的。
const RECENT_CAP: usize = 30;
/// 发出去的前文最多多少字(服务端还会再截:识别只用末尾 60 字,整理用末尾 200 字)。
pub const BEFORE_MAX_CHARS: usize = 300;
/// 窗口标题最多多少字。
const TITLE_MAX_CHARS: usize = 120;

/// 录音的 WebSocket 上发的 `context` 消息(服务端 `ready` 里报了 `context: true` 才发)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DictationContext {
    /// 光标前的文字,末尾就是光标处。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub before: String,
    /// 光标后的文字,开头就是光标处(读光标前后的文字那一步才会有)。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub after: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub app: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// `history`:前文是本应用最近输进这个窗口的几句;`caret`:读到的光标前后的文字。
    pub source: &'static str,
}

impl DictationContext {
    /// 服务端用得上的一样都没有(只有应用名不算:服务端拿它只记日志)。
    pub fn is_empty(&self) -> bool {
        self.before.is_empty() && self.after.is_empty() && self.title.is_empty()
    }

    pub fn to_message(&self) -> String {
        let mut v = serde_json::to_value(self).unwrap_or_default();
        v["type"] = "context".into();
        v.to_string()
    }
}

/// 前台窗口:哪个应用、标题是什么。两样都相同,就当是「同一个窗口」。
///
/// 标题先过一遍 [`normalize_title`]:编辑器改过没存会在标题上加 `*` / `●`,聊天网页会加
/// 「(3) 」未读数 —— 刚输进去一句,标题就变了,不去掉的话下一句就认不出是同一个窗口。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Foreground {
    pub app: String,
    pub title: String,
}

/// 去掉标题上随内容变来变去的记号:开头的 `*` `●` `•` 和「(3) 」这类未读数,结尾的 ` *`。
pub fn normalize_title(title: &str) -> String {
    let mut t = title.trim();
    loop {
        let before = t;
        t = t.trim_start_matches(['*', '●', '•', '◦']).trim_start();
        if let Some(rest) = t.strip_prefix('(') {
            if let Some((count, after)) = rest.split_once(')') {
                if !count.is_empty() && count.chars().all(|c| c.is_ascii_digit() || c == '+') {
                    t = after.trim_start();
                }
            }
        }
        t = t.trim_end_matches(['*', '●']).trim_end();
        if t == before {
            return t.to_string();
        }
    }
}

struct Recent {
    window: Foreground,
    text: String,
    at: Instant,
}

static RECENT: Mutex<VecDeque<Recent>> = Mutex::new(VecDeque::new());

/// 一句话自动输进了 `window`:记下来,下一句往这个窗口说时当前文。
pub fn remember_output(window: &Foreground, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    if let Ok(mut recent) = RECENT.lock() {
        push_recent(&mut recent, window.clone(), text.to_string(), Instant::now());
    }
}

/// 记着的句子全部忘掉(设置里关掉上下文感知时)。
pub fn forget_outputs() {
    if let Ok(mut recent) = RECENT.lock() {
        recent.clear();
    }
}

fn push_recent(recent: &mut VecDeque<Recent>, window: Foreground, text: String, at: Instant) {
    recent.retain(|r| at.saturating_duration_since(r.at) <= RECENT_WINDOW);
    recent.push_back(Recent { window, text, at });
    while recent.len() > RECENT_CAP {
        recent.pop_front();
    }
}

/// 最近输进 `window` 的几句接起来,只留末尾 `BEFORE_MAX_CHARS` 个字。
fn recent_before(recent: &VecDeque<Recent>, window: &Foreground, now: Instant) -> String {
    let mut texts: Vec<&str> = recent
        .iter()
        .rev()
        .filter(|r| &r.window == window && now.saturating_duration_since(r.at) <= RECENT_WINDOW)
        .take(RECENT_PER_WINDOW)
        .map(|r| r.text.as_str())
        .collect();
    texts.reverse();
    tail_chars(&join_sentences(&texts), BEFORE_MAX_CHARS)
}

/// 几句话接起来:中文直接相连;前一句以英文字母、数字或英文标点结尾、后一句以英文字母或
/// 数字开头时补一个空格(和服务端接分段结果的规则一样,见 services/segmenter.py)。
pub fn join_sentences(texts: &[&str]) -> String {
    let mut out = String::new();
    for text in texts {
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let starts_ascii = text.chars().next().is_some_and(|c| c.is_ascii_alphanumeric());
        let ends_ascii = out
            .chars()
            .last()
            .is_some_and(|c| c.is_ascii_alphanumeric() || ".,!?;:".contains(c));
        if starts_ascii && ends_ascii {
            out.push(' ');
        }
        out.push_str(text);
    }
    out
}

/// 末尾 `n` 个字(按字符,不按字节:不能把一个汉字劈开)。
pub fn tail_chars(text: &str, n: usize) -> String {
    let count = text.chars().count();
    text.chars().skip(count.saturating_sub(n)).collect()
}

fn head_chars(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

/// 这一次录音要发的上下文。什么都没取到、或者前台是本应用自己的窗口(在主界面上点的录音,
/// 结果不会自动输进哪里)时 None。
///
/// 要在主线程上调:macOS 上问前台应用走的是 AppKit(调用方见 lib.rs 的 `capture_context`)。
pub fn capture() -> Option<DictationContext> {
    let window = foreground()?;
    let before = RECENT
        .lock()
        .map(|r| recent_before(&r, &window, Instant::now()))
        .unwrap_or_default();
    let ctx = DictationContext {
        before,
        after: String::new(),
        title: head_chars(window.title.trim(), TITLE_MAX_CHARS),
        app: window.app,
        source: "history",
    };
    (!ctx.is_empty()).then_some(ctx)
}

/// 现在在前台的窗口。拿不到的项是空串;没有前台窗口、或者前台是本应用自己的窗口时 None。
///
/// Windows:`GetForegroundWindow` 的标题,和它所属进程的可执行文件名(`WeChat.exe`)。
#[cfg(target_os = "windows")]
pub fn foreground() -> Option<Foreground> {
    use std::ffi::c_void;
    #[link(name = "user32")]
    extern "system" {
        fn GetForegroundWindow() -> *mut c_void;
        fn GetWindowTextW(hwnd: *mut c_void, text: *mut u16, max: i32) -> i32;
        fn GetWindowThreadProcessId(hwnd: *mut c_void, process_id: *mut u32) -> u32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn QueryFullProcessImageNameW(
            process: *mut c_void,
            flags: u32,
            name: *mut u16,
            size: *mut u32,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == std::process::id() {
            return None;
        }
        let mut buf = [0u16; 512];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        let title = normalize_title(&String::from_utf16_lossy(&buf[..n.max(0) as usize]));

        let mut app = String::new();
        if pid != 0 {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if !process.is_null() {
                let mut path = [0u16; 1024];
                let mut size = path.len() as u32;
                if QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut size) != 0 {
                    let full = String::from_utf16_lossy(&path[..size as usize]);
                    app = exe_name(&full).to_string();
                }
                CloseHandle(process);
            }
        }
        Some(Foreground { app, title })
    }
}

/// macOS:前台应用的显示名(`NSWorkspace.frontmostApplication.localizedName`)。标题要
/// 辅助功能接口才拿得到,留给读光标前后文字那一步。必须在主线程上调。
#[cfg(target_os = "macos")]
pub fn foreground() -> Option<Foreground> {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    unsafe {
        let workspace: *mut AnyObject = msg_send![class!(NSWorkspace), sharedWorkspace];
        if workspace.is_null() {
            return None;
        }
        let app: *mut AnyObject = msg_send![workspace, frontmostApplication];
        if app.is_null() {
            return None;
        }
        let pid: i32 = msg_send![app, processIdentifier];
        if pid as u32 == std::process::id() {
            return None;
        }
        let mut name = String::new();
        let ns_name: *mut AnyObject = msg_send![app, localizedName];
        if !ns_name.is_null() {
            let utf8: *const std::os::raw::c_char = msg_send![ns_name, UTF8String];
            if !utf8.is_null() {
                name = std::ffi::CStr::from_ptr(utf8).to_string_lossy().into_owned();
            }
        }
        Some(Foreground {
            app: name,
            title: String::new(),
        })
    }
}

/// 其它平台(Linux)先不认前台窗口:所有窗口当成同一个,前文就是最近输进去的几句。
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn foreground() -> Option<Foreground> {
    Some(Foreground::default())
}

/// `C:\Program Files\Tencent\WeChat\WeChat.exe` → `WeChat.exe`。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn exe_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(app: &str, title: &str) -> Foreground {
        Foreground {
            app: app.into(),
            title: title.into(),
        }
    }

    #[test]
    fn recent_lines_of_the_same_window_become_the_text_before() {
        let t0 = Instant::now();
        let mut recent = VecDeque::new();
        let chat = win("WeChat.exe", "开黑群");
        push_recent(&mut recent, chat.clone(), "这个游戏最近延迟特别高。".into(), t0);
        push_recent(
            &mut recent,
            win("Code.exe", "lib.rs"),
            "别的窗口".into(),
            t0,
        );
        push_recent(&mut recent, chat.clone(), "ping有两百多。".into(), t0);
        assert_eq!(
            recent_before(&recent, &chat, t0),
            "这个游戏最近延迟特别高。ping有两百多。"
        );
        // 标题不同(微信里切到了另一个群)就不算同一个窗口
        assert_eq!(recent_before(&recent, &win("WeChat.exe", "家人群"), t0), "");
    }

    #[test]
    fn only_the_last_few_and_only_recent_ones() {
        let t0 = Instant::now();
        let mut recent = VecDeque::new();
        let w = win("notepad.exe", "笔记");
        for i in 0..5 {
            push_recent(&mut recent, w.clone(), format!("第{}句。", i), t0);
        }
        assert_eq!(recent_before(&recent, &w, t0), "第2句。第3句。第4句。");
        // 过了 10 分钟就不算前文了
        let later = t0 + RECENT_WINDOW + Duration::from_secs(1);
        assert_eq!(recent_before(&recent, &w, later), "");
        // 记新的一句时,过期的顺手丢掉
        push_recent(&mut recent, w.clone(), "新的。".into(), later);
        assert_eq!(recent.len(), 1);
    }

    #[test]
    fn the_list_is_capped() {
        let t0 = Instant::now();
        let mut recent = VecDeque::new();
        for i in 0..(RECENT_CAP + 10) {
            push_recent(&mut recent, win("a", &i.to_string()), "x".into(), t0);
        }
        assert_eq!(recent.len(), RECENT_CAP);
    }

    #[test]
    fn text_before_keeps_the_end_without_splitting_characters() {
        let t0 = Instant::now();
        let mut recent = VecDeque::new();
        let w = win("a", "b");
        push_recent(&mut recent, w.clone(), "旧".repeat(BEFORE_MAX_CHARS) + "新", t0);
        let before = recent_before(&recent, &w, t0);
        assert_eq!(before.chars().count(), BEFORE_MAX_CHARS);
        assert!(before.ends_with('新'));
    }

    #[test]
    fn english_sentences_get_a_space_chinese_ones_do_not() {
        assert_eq!(join_sentences(&["Hello there.", "How are you?"]), "Hello there. How are you?");
        assert_eq!(join_sentences(&["你好。", "明天见。"]), "你好。明天见。");
        assert_eq!(join_sentences(&["我改了 bug", "OK 了"]), "我改了 bug OK 了");
        assert_eq!(join_sentences(&["  ", "好的"]), "好的");
    }

    #[test]
    fn message_has_type_and_skips_empty_fields() {
        let ctx = DictationContext {
            before: "前文".into(),
            title: "开黑群".into(),
            app: "WeChat.exe".into(),
            source: "history",
            ..Default::default()
        };
        let v: serde_json::Value = serde_json::from_str(&ctx.to_message()).unwrap();
        assert_eq!(v["type"], "context");
        assert_eq!(v["before"], "前文");
        assert_eq!(v["title"], "开黑群");
        assert_eq!(v["app"], "WeChat.exe");
        assert_eq!(v["source"], "history");
        assert!(v.get("after").is_none());
    }

    #[test]
    fn app_name_alone_is_empty() {
        let ctx = DictationContext {
            app: "WeChat.exe".into(),
            source: "history",
            ..Default::default()
        };
        assert!(ctx.is_empty());
    }

    #[test]
    fn title_markers_that_change_after_typing_are_ignored() {
        assert_eq!(normalize_title("*无标题 - 记事本"), "无标题 - 记事本");
        assert_eq!(normalize_title("● lib.rs - voice-input - Visual Studio Code"), "lib.rs - voice-input - Visual Studio Code");
        assert_eq!(normalize_title("(3) 开黑群"), "开黑群");
        assert_eq!(normalize_title("(99+) • 开黑群"), "开黑群");
        assert_eq!(normalize_title("notes.txt *"), "notes.txt");
        // 括号里不是数字的是标题本身的一部分
        assert_eq!(normalize_title("(草稿) 周报"), "(草稿) 周报");
        assert_eq!(normalize_title("  "), "");
    }

    #[test]
    fn exe_name_strips_the_folder() {
        assert_eq!(exe_name(r"C:\Program Files\Tencent\WeChat\WeChat.exe"), "WeChat.exe");
        assert_eq!(exe_name("notepad.exe"), "notepad.exe");
    }
}
