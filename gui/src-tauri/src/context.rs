//! 上下文感知:按下快捷键时告诉服务端「光标在哪个应用、前面写着什么」,识别和整理拿它判断
//! 同音字、人名和术语怎么写(前文提过「石枫」,这句的 shí fēng 就写成石枫)。
//!
//! 服务端见 services/dictation_context.py,设计和后面几步见 docs/context-and-alternatives.md。
//! 现在发的是:
//!
//! - 前台应用名和窗口标题;
//! - 光标前后已经写着的文字(caret.rs 读的,`source` 是 `caret`);
//! - 输入框外面、页面上在它前面的文字(`nearby`,只有 Windows 上 Chrome 内核的应用有):聊天窗口里
//!   就是上面的对话。和光标前的文字分开发,也不用来补标点;
//! - 读不到时(微信这类自己画界面的应用、读文字关着、「不读的应用」名单里的),退回本应用
//!   最近输进**同一个窗口**(应用名 + 标题相同)的几句,当作「光标前的文字」(`history`)。
//!
//! 读到的光标前文字还用在输出那一步:前一句没有结尾标点(「聊天」预设把整段最后的句号省掉)时,
//! 给这一句前面补上,见 [`separator`]。读不到时(微信),上一句输进去之后没碰过键盘鼠标的话,
//! 光标前就是那一句,照样能补,见 [`separator_for`] 和 input_watch.rs。
//!
//! 设置里「上下文感知」关掉就什么都不发。只发给自己配的识别服务;服务端日志只记长度。

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::caret::CaretText;
use crate::input_watch;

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
    /// 输入框外面、页面上在它前面的文字,原样发(夹着按钮名、时间),服务端清理。2.13.0 及更早的
    /// 服务端不认这一项,忽略。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub nearby: String,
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
        self.before.is_empty()
            && self.after.is_empty()
            && self.nearby.is_empty()
            && self.title.is_empty()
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

/// 刚输进去的那一句和它输进的窗口。只在读不到光标前文字时拿来补标点([`separator_for`])。
static LAST_OUTPUT: Mutex<Option<Recent>> = Mutex::new(None);

/// 要往前台窗口里输字了:上一句作废,也先别看键盘 —— 我们模拟的 Ctrl+V 不是用户按的。
pub fn begin_output() {
    input_watch::disarm();
    if let Ok(mut last) = LAST_OUTPUT.lock() {
        last.take();
    }
}

/// 一句话刚输进 `window`:记下来,并从现在开始看用户碰没碰过键盘鼠标。要在输完之后马上调:
/// 晚了就漏掉用户紧接着按的回车。
pub fn finish_output(window: &Foreground, text: &str) {
    if let Ok(mut last) = LAST_OUTPUT.lock() {
        *last = Some(Recent {
            window: window.clone(),
            text: text.to_string(),
            at: Instant::now(),
        });
    }
    input_watch::arm();
}

/// 输进 `window` 的那句被用户在候选条里换了个词:记着的也跟着换,下一句的前文才对得上。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn replace_output(window: &Foreground, old: &str, new: &str) {
    if let Ok(mut recent) = RECENT.lock() {
        replace_recent(&mut recent, window, old.trim(), new.trim());
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn replace_recent(recent: &mut VecDeque<Recent>, window: &Foreground, old: &str, new: &str) {
    let last = recent.iter_mut().rev().find(|r| &r.window == window && r.text == old);
    if let Some(last) = last {
        last.text = new.to_string();
    }
}

/// 粘贴之后读到输入框里的字变过的应用。没变过的,读到「没变」不能当成没贴进去(caret.rs 的
/// `pasted`)。只记应用名,只在内存里。
static REFLECTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn saw_a_paste(app: &str) {
    if let Ok(mut apps) = REFLECTS.lock() {
        if !app.is_empty() && !apps.iter().any(|a| a == app) {
            apps.push(app.to_string());
        }
    }
}

pub fn reflects_pastes(app: &str) -> bool {
    REFLECTS
        .lock()
        .is_ok_and(|apps| apps.iter().any(|a| a == app))
}

/// 记着的句子全部忘掉(设置里关掉上下文感知时)。读到的光标前后文字也一起丢掉。
pub fn forget_outputs() {
    begin_output();
    if let Ok(mut recent) = RECENT.lock() {
        recent.clear();
    }
    if let Ok(mut last) = LAST_CARET.lock() {
        last.take();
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

/// 这一次录音读到的光标前后文字和当时的窗口,留给输出那一步补标点([`separator_for`])。
/// 每次录音开始时清掉([`begin_capture`]),一句只用一次。
static LAST_CARET: Mutex<Option<(Foreground, CaretText)>> = Mutex::new(None);

/// 最近一次录音是什么时候开始的,也就是读光标文字的时候([`landed_since_capture`])。
static CAPTURE_STARTED: Mutex<Option<Instant>> = Mutex::new(None);

/// 一次录音开始:上一次读到的光标文字作废(这次读不到时不能拿上一次的补标点)。
pub fn begin_capture() {
    if let Ok(mut started) = CAPTURE_STARTED.lock() {
        *started = Some(Instant::now());
    }
    if let Ok(mut last) = LAST_CARET.lock() {
        last.take();
    }
}

/// 这一次录音要发的上下文。`caret` 是读到的光标前后文字(没读、读不到时 None)。
/// 什么都没有时 None。
///
/// 读到了光标文字但前后都是空的(刚发完消息、输入框空着),前文仍用最近输进这个窗口的几句:
/// 聊天的上一条和这一条往往说的是同一件事。页面上的文字不管框空不空都带上。
pub fn capture(window: Foreground, mut caret: Option<CaretText>) -> Option<DictationContext> {
    // 先拿走:留给补标点的那一份只该有框里的字。
    let nearby = caret
        .as_mut()
        .map(|c| std::mem::take(&mut c.nearby))
        .unwrap_or_default();
    if let (Some(caret), Ok(mut last)) = (&caret, LAST_CARET.lock()) {
        *last = Some((window.clone(), caret.clone()));
    }
    let (before, after, source) = match caret {
        Some(c) if !c.before.trim().is_empty() || !c.after.trim().is_empty() => {
            (tail_chars(&c.before, BEFORE_MAX_CHARS), c.after, "caret")
        }
        _ => {
            let before = RECENT
                .lock()
                .map(|r| recent_before(&r, &window, Instant::now()))
                .unwrap_or_default();
            (before, String::new(), "history")
        }
    };
    let ctx = DictationContext {
        before,
        after,
        nearby: nearby.trim().to_string(),
        title: head_chars(window.title.trim(), TITLE_MAX_CHARS),
        app: window.app,
        source,
    };
    (!ctx.is_empty()).then_some(ctx)
}

/// 前台应用在不在「不读文字的应用」名单里。不分大小写,`.exe` 可写可不写。
pub fn is_excluded(app: &str, excluded: &[String]) -> bool {
    let strip = |s: &str| {
        let s = s.trim().to_lowercase();
        s.strip_suffix(".exe").map(str::to_string).unwrap_or(s)
    };
    let app = strip(app);
    !app.is_empty() && excluded.iter().any(|e| strip(e) == app)
}

/// 输出前问一句:这一句前面要补什么(见 [`separator`]),和凭什么这么定的(写日志用,不含内容)。
///
/// 上一句是这次按下快捷键之后才输进去的([`landed_since_capture`]),用 [`separator_after_reread`]。
///
/// 先看这次录音开始时读到的光标文字,窗口换了(录音时切到了别的窗口)就不补,只用一次。没读到
/// (微信这类应用、读文字关着、「不读的应用」)就看上一句:也输进了这个窗口、之后用户没按过键
/// 也没点过鼠标,光标就还在那一句末尾。
pub fn separator_for(window: &Foreground, text: &str) -> (&'static str, &'static str) {
    match LAST_CARET.lock().ok().and_then(|mut l| l.take()) {
        Some((captured, caret)) if &captured == window => (
            separator(&caret.before, &caret.after, text),
            "读到的光标前文字",
        ),
        Some(_) => ("", "录音时换了窗口"),
        None => separator_after_last_output(window, text, input_watch::untouched()),
    }
}

/// 说得快:上一句还没输进 `window`,用户就按下快捷键说下一句了。那时读到的光标文字里没有上一句,
/// 不能拿来补标点,要重新读一次(见 [`separator_after_reread`])。
pub fn landed_since_capture(window: &Foreground) -> bool {
    let Some(started) = CAPTURE_STARTED.lock().ok().and_then(|s| *s) else {
        return false;
    };
    LAST_OUTPUT.lock().is_ok_and(|last| {
        last.as_ref()
            .is_some_and(|last| &last.window == window && last.at > started)
    })
}

/// 和 [`separator_for`] 一样,用输出前重新读到的光标文字 `caret`。没读到(读文字关着、「不读的
/// 应用」、微信)就看上一句。
pub fn separator_after_reread(
    window: &Foreground,
    caret: Option<&CaretText>,
    text: &str,
) -> (&'static str, &'static str) {
    // 按下快捷键时读的那一份过时了。
    if let Ok(mut last) = LAST_CARET.lock() {
        last.take();
    }
    match caret {
        Some(caret) => (
            separator(&caret.before, &caret.after, text),
            "上一句刚进去,重新读到的光标前文字",
        ),
        None => separator_after_last_output(window, text, input_watch::untouched()),
    }
}

/// `untouched`:上一句输进去之后用户什么都没碰过。碰过就不补:可能按回车发出去了(输入框空了),
/// 也可能挪了光标、自己接着打了字。
fn separator_after_last_output(
    window: &Foreground,
    text: &str,
    untouched: bool,
) -> (&'static str, &'static str) {
    let Ok(last) = LAST_OUTPUT.lock() else {
        return ("", "没读到光标前文字");
    };
    match last.as_ref() {
        Some(last) if &last.window == window && last.at.elapsed() <= RECENT_WINDOW => {
            if untouched {
                (separator(&last.text, "", text), "刚输进去的上一句")
            } else {
                ("", "没读到光标前文字,上一句之后碰过键盘或鼠标")
            }
        }
        _ => ("", "没读到光标前文字,这个窗口里也没有上一句"),
    }
}

/// 输进去之前,这一句前面要不要补标点或空格。
///
/// 「聊天」预设把整段最后的句号省掉(方便直接发出去),而每句话是单独整理的 —— 连着说两句、
/// 输进同一个框时,前一句没有句号,两句就粘在一起了。读到光标前的文字时在这里补上:
///
/// - 前一句以字(汉字、字母、数字)结尾:补上被省掉的句号。前一句里有汉字补「。」,
///   纯英文补「. 」;
/// - 前一句以英文标点结尾、这句以英文字母或数字开头:补一个空格;
/// - 其余不补:光标前是空的、空白或换行(新的一段、刚发完消息),前一句已经有标点,
///   这句以标点开头,或者光标后面同一行还有字(在句子中间插话)。
pub fn separator(before: &str, after: &str, text: &str) -> &'static str {
    let Some(first) = text.trim_start().chars().next() else {
        return "";
    };
    if after
        .split('\n')
        .next()
        .is_some_and(|line| !line.trim().is_empty())
    {
        return "";
    }
    let Some(last) = before.chars().last() else {
        return "";
    };
    if last.is_whitespace() || !first.is_alphanumeric() {
        return "";
    }
    if last.is_alphanumeric() {
        let sentence = before
            .rsplit(['。', '！', '？', '.', '!', '?', '\n'])
            .next()
            .unwrap_or(before);
        return if sentence.chars().any(is_cjk) { "。" } else { ". " };
    }
    if ".,!?;:".contains(last) && first.is_ascii_alphanumeric() {
        return " ";
    }
    ""
}

/// 汉字(含扩展区、兼容区)、假名、谚文。
fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF
        | 0xF900..=0xFAFF | 0x20000..=0x2FFFF)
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

        Some(Foreground {
            app: process_name(pid),
            title,
        })
    }
}

/// 这个进程的可执行文件名(`WeChat.exe`)。问不出来(没有这个进程、没权限)是空串。
#[cfg(target_os = "windows")]
pub fn process_name(pid: u32) -> String {
    use std::ffi::c_void;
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

    let mut name = String::new();
    if pid == 0 {
        return name;
    }
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if !process.is_null() {
            let mut path = [0u16; 1024];
            let mut size = path.len() as u32;
            if QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut size) != 0 {
                let full = String::from_utf16_lossy(&path[..size as usize]);
                name = exe_name(&full).to_string();
            }
            CloseHandle(process);
        }
    }
    name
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

/// Linux:X11 下按 EWMH 读前台窗口(`_NET_ACTIVE_WINDOW`)的标题和进程名,见 x11_window.rs。
///
/// Wayland 会话拿不到别的应用的窗口(协议就不给),问不出来时也一样:退回「所有窗口当成同一个」,
/// 前文就是最近输进去的几句。
#[cfg(target_os = "linux")]
pub fn foreground() -> Option<Foreground> {
    use crate::x11_window::{active_window, Active};
    if crate::hotkey::wayland_session().is_some() {
        return Some(Foreground::default());
    }
    match active_window() {
        Active::Window(w) if w.pid == Some(std::process::id()) => None,
        Active::Window(w) => Some(Foreground {
            app: w.app,
            title: normalize_title(&w.title),
        }),
        Active::NoWindow => None,
        Active::Unknown => Some(Foreground::default()),
    }
}

/// 其它平台先不认前台窗口:所有窗口当成同一个,前文就是最近输进去的几句。
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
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

    /// 候选条里换了一个词:同一个窗口里最近的那一句跟着换,别的窗口里说过同样的话不动。
    #[test]
    fn a_word_changed_in_the_popup_changes_the_remembered_sentence() {
        let (here, there) = (win("notepad.exe", "笔记"), win("chrome.exe", "群聊"));
        let t0 = Instant::now();
        let mut recent = VecDeque::new();
        for w in [&here, &there, &here] {
            push_recent(&mut recent, w.clone(), "指派给王瑞。".into(), t0);
        }
        replace_recent(&mut recent, &here, "指派给王瑞。", "指派给王睿。");
        let texts: Vec<&str> = recent.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["指派给王瑞。", "指派给王瑞。", "指派给王睿。"]);
        replace_recent(&mut recent, &here, "没说过的", "不该出现");
        assert!(recent.iter().all(|r| r.text != "不该出现"));
    }

    /// 下面几个测试动的是全局的 RECENT / LAST_CARET / LAST_OUTPUT,测试是并行跑的,排个队。
    static GLOBALS: Mutex<()> = Mutex::new(());

    fn caret(before: &str, after: &str) -> CaretText {
        CaretText {
            before: before.into(),
            after: after.into(),
            exact: true,
            ..Default::default()
        }
    }

    /// 页面上的文字:发给服务端,但不当光标前的文字 —— 空输入框里的第一句不能以句号开头。
    #[test]
    fn page_text_is_sent_but_never_used_for_punctuation() {
        let _guard = GLOBALS.lock().unwrap_or_else(|e| e.into_inner());
        let w = win("chrome.exe", "群聊");
        forget_outputs();
        begin_capture();
        let page = CaretText {
            exact: true,
            nearby: "周明\n石枫把接口改完了\n".into(),
            ..Default::default()
        };
        let ctx = capture(w.clone(), Some(page.clone())).unwrap();
        assert_eq!((ctx.before.as_str(), ctx.nearby.as_str()), ("", "周明\n石枫把接口改完了"));
        assert!(ctx.to_message().contains("石枫"));
        assert_eq!(separator_for(&w, "我下午看一下").0, "");
        // 框里有字时两样都发,补标点只看框里的
        let ctx = capture(w.clone(), Some(CaretText { before: "好的".into(), ..page })).unwrap();
        assert_eq!((ctx.before.as_str(), ctx.source), ("好的", "caret"));
        assert!(ctx.nearby.contains("石枫"));
        assert_eq!(separator_for(&w, "我下午看一下").0, "。");
        forget_outputs();
    }

    #[test]
    fn caret_text_wins_over_history_and_empty_caret_falls_back() {
        let _guard = GLOBALS.lock().unwrap_or_else(|e| e.into_inner());
        let w = win("notepad.exe", "笔记");
        forget_outputs();
        remember_output(&w, "记过的一句。");
        let ctx = capture(w.clone(), Some(caret("光标前", "光标后"))).unwrap();
        assert_eq!((ctx.before.as_str(), ctx.after.as_str(), ctx.source), ("光标前", "光标后", "caret"));
        // 读到了但框是空的(刚发完消息):前文用最近输进去的几句
        let ctx = capture(w.clone(), Some(caret("", " "))).unwrap();
        assert_eq!((ctx.before.as_str(), ctx.source), ("记过的一句。", "history"));
        // 没读(关着、名单里的、读不到)
        let ctx = capture(w.clone(), None).unwrap();
        assert_eq!(ctx.source, "history");
        forget_outputs();
    }

    #[test]
    fn the_period_dropped_by_the_chat_preset_comes_back() {
        assert_eq!(separator("今天天气不错", "", "我们出去玩吧"), "。");
        assert_eq!(separator("我刚买了 iPad", "", "想用来记笔记"), "。");
        assert_eq!(separator("Call Mark at ten", "", "Thanks"), ". ");
        assert_eq!(separator("ship it", "", "我们周一发"), ". ");
        assert_eq!(separator("第一句。第二句", "", "第三句"), "。");
    }

    #[test]
    fn nothing_is_added_where_it_does_not_belong() {
        // 前一句已经有标点
        assert_eq!(separator("今天天气不错。", "", "我们出去玩吧"), "");
        assert_eq!(separator("真的吗？", "", "我不信"), "");
        assert_eq!(separator("好的，", "", "收到"), "");
        // 光标前是空的、空白、换行:新的一段,或者刚发完消息
        assert_eq!(separator("", "", "你好"), "");
        assert_eq!(separator("第一段\n", "", "第二段"), "");
        assert_eq!(separator("@张三 ", "", "你好"), "");
        // 光标后面同一行还有字:在句子中间插话
        assert_eq!(separator("今天天气", "不错", "真的"), "");
        // 光标后面只有换行、空白:还是在末尾
        assert_eq!(separator("今天天气不错", "\n下一段", "我们出去玩吧"), "。");
        assert_eq!(separator("今天天气不错", "  ", "我们出去玩吧"), "。");
        // 这句以标点开头,或者是空的
        assert_eq!(separator("今天天气不错", "", "，我们出去玩吧"), "");
        assert_eq!(separator("今天天气不错", "", "  "), "");
        // 前一句以表情、引号结尾:拿不准,不补
        assert_eq!(separator("哈哈😂", "", "笑死"), "");
        assert_eq!(separator("他说「好」", "", "然后走了"), "");
    }

    #[test]
    fn english_after_english_punctuation_gets_a_space() {
        assert_eq!(separator("Done.", "", "Next one"), " ");
        assert_eq!(separator("Done.", "", "下一个"), "");
        assert_eq!(separator("好。", "", "OK"), "");
    }

    #[test]
    fn the_caret_text_is_used_once_and_only_for_the_same_window() {
        let _guard = GLOBALS.lock().unwrap_or_else(|e| e.into_inner());
        let w = win("WeChat.exe", "开黑群");
        begin_capture();
        capture(w.clone(), Some(caret("今天天气不错", "")));
        assert_eq!(separator_for(&win("WeChat.exe", "家人群"), "我们出去玩吧").0, "");
        capture(w.clone(), Some(caret("今天天气不错", "")));
        assert_eq!(separator_for(&w, "我们出去玩吧").0, "。");
        assert_eq!(separator_for(&w, "我们出去玩吧").0, "");
        // 新的一次录音没读到光标文字:不能拿上一次的
        capture(w.clone(), Some(caret("今天天气不错", "")));
        begin_capture();
        capture(w.clone(), None);
        assert_eq!(separator_for(&w, "我们出去玩吧").0, "");
    }

    /// 微信:光标前的文字读不到,靠刚输进去的上一句。
    #[test]
    fn unreadable_apps_use_the_last_output_until_the_user_touches_anything() {
        let _guard = GLOBALS.lock().unwrap_or_else(|e| e.into_inner());
        let w = win("Weixin.exe", "微信");
        let sep = |window: &Foreground, untouched| {
            separator_after_last_output(window, "我们出去玩吧", untouched).0
        };
        begin_output();
        // 还没输过
        assert_eq!(sep(&w, true), "");
        finish_output(&w, "今天天气不错");
        assert_eq!(sep(&w, true), "。");
        // 按过回车(发出去了)、点过鼠标、自己打过字
        assert_eq!(sep(&w, false), "");
        // 别的窗口
        assert_eq!(sep(&win("notepad.exe", "笔记"), true), "");
        // 上一句自己有标点
        finish_output(&w, "真的吗？");
        assert_eq!(sep(&w, true), "");
        // 正在输下一句、或者关掉了上下文感知:上一句作废
        finish_output(&w, "今天天气不错");
        begin_output();
        assert_eq!(sep(&w, true), "");
        finish_output(&w, "今天天气不错");
        forget_outputs();
        assert_eq!(sep(&w, true), "");
    }

    /// 读到了、但输入框是空的(消息刚发出去):以读到的为准,不能再拿上一句去补。
    #[test]
    fn an_empty_box_that_can_be_read_never_falls_back_to_the_last_output() {
        let _guard = GLOBALS.lock().unwrap_or_else(|e| e.into_inner());
        let w = win("chrome.exe", "聊天");
        finish_output(&w, "今天天气不错");
        begin_capture();
        capture(w.clone(), Some(caret("", "")));
        assert_eq!(separator_for(&w, "我们出去玩吧"), ("", "读到的光标前文字"));
        forget_outputs();
    }

    /// 上一句还没出来就开始说下一句:按下快捷键时框还是空的,输出前要重新读。
    /// 真机上出现过「今天下午 3 点开会记得带上合同。」,中间少一个句号。
    #[test]
    fn a_sentence_that_landed_after_the_hotkey_needs_a_fresh_read() {
        let _guard = GLOBALS.lock().unwrap_or_else(|e| e.into_inner());
        let tick = || std::thread::sleep(Duration::from_millis(2));
        let w = win("notepad.exe", "笔记");
        forget_outputs();
        begin_capture();
        capture(w.clone(), Some(caret("", "")));
        // 上一句还没进去(或者根本没有上一句)
        assert!(!landed_since_capture(&w));
        tick();
        finish_output(&w, "今天下午 3 点开会");
        assert!(landed_since_capture(&w));
        // 进的是别的窗口,和这一句没关系
        assert!(!landed_since_capture(&win("chrome.exe", "群聊")));
        let read = caret("今天下午 3 点开会", "");
        assert_eq!(separator_after_reread(&w, Some(&read), "记得带上合同。").0, "。");
        // 重新读到框是空的(已经发出去了):不能以句号开头
        assert_eq!(separator_after_reread(&w, Some(&caret("", "")), "记得带上合同。").0, "");
        // 过时的那一份不能留给再下一句
        assert!(LAST_CARET.lock().unwrap().is_none());
        // 上一句进去之后才按的快捷键:按下时读到的就是对的
        tick();
        begin_capture();
        assert!(!landed_since_capture(&w));
        forget_outputs();
    }

    #[test]
    fn excluded_apps_match_without_case_or_exe() {
        let list = vec!["KeePass".to_string(), "1Password.exe".to_string()];
        assert!(is_excluded("KeePass.exe", &list));
        assert!(is_excluded("keepass.EXE", &list));
        assert!(is_excluded("1Password", &list));
        assert!(!is_excluded("WeChat.exe", &list));
        assert!(!is_excluded("", &list));
    }

    #[test]
    fn an_app_is_trusted_after_one_visible_paste() {
        assert!(!reflects_pastes("trusted-after-paste.exe"));
        saw_a_paste("trusted-after-paste.exe");
        assert!(reflects_pastes("trusted-after-paste.exe"));
        // 问不出名字的应用不能互相作保
        saw_a_paste("");
        assert!(!reflects_pastes(""));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn process_name_of_this_process_and_of_none() {
        assert!(process_name(std::process::id()).ends_with(".exe"));
        assert_eq!(process_name(0), "");
    }

    #[test]
    fn exe_name_strips_the_folder() {
        assert_eq!(exe_name(r"C:\Program Files\Tencent\WeChat\WeChat.exe"), "WeChat.exe");
        assert_eq!(exe_name("notepad.exe"), "notepad.exe");
    }
}
