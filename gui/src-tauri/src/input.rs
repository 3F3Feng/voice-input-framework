//! Auto-input: type text into the active window using keyboard simulation.
//! Uses the `enigo` crate for cross-platform keyboard input.
//!
//! 模拟键盘的函数(`type_text` / `press_paste`)**只能在主线程上调**(调用方用 `lib.rs` 的
//! `on_main_thread`):macOS 上 enigo 查键盘布局走 `TSMGetInputSourceProperty`,在别的线程上调会
//! SIGTRAP。转写完要不要自动输出的判断(`decide_auto_output` 等)在哪个线程都能调。

use enigo::{Direction, Enigo, Key, Keyboard};
use serde::Serialize;

use crate::config::InputMethod;
use crate::i18n::t;
use crate::tr;

/// 一句话转写完之后,要不要把它自动送出去。
///
/// 这一步以前在前端:主窗口的 webview 收到 `transcribe-done` 再用
/// `document.hasFocus()` 判断主窗口在不在前台。开机自启时主窗口建出来就被藏起来、
/// 从没显示过,按日志和代码推断那个 webview 里的 `hasFocus()` 一直是 true(见 `lib.rs` 的
/// `auto_output_after_transcribe`),于是每一句都被当成「主窗口在前台」跳过了。
/// 现在由 Rust 在转写完成时决定,「本应用在不在前台」问的是操作系统。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoOutput {
    /// 设置里没开「自动输入」:结果只留在主窗口 / 托盘里。
    Off,
    /// 本应用自己的窗口在前台:敲进去只会敲给自己。不输,提示用户用「⌨️ 输入」按钮
    /// (它会先把前台交还给上一个应用)。
    SkipAppInFront,
    /// 按配置的方式送进当前焦点窗口。
    Deliver,
}

/// `app_in_front`:前台窗口是不是本应用的(由调用方问操作系统)。
///
/// 「只复制」不碰任何窗口,本应用在不在前台都照样复制。
pub fn decide_auto_output(auto_input: bool, method: InputMethod, app_in_front: bool) -> AutoOutput {
    if !auto_input {
        AutoOutput::Off
    } else if method == InputMethod::Copy {
        AutoOutput::Deliver
    } else if app_in_front {
        AutoOutput::SkipAppInFront
    } else {
        AutoOutput::Deliver
    }
}

/// 非 Windows 平台上「主窗口在前台」的判定:看得见、没最小化、而且拿着焦点。
///
/// 三项都来自窗口系统,不看 webview:一个从没显示过的藏着的窗口,webview 里可能
/// 还以为自己有焦点,但它既不可见也不会是前台。
#[cfg_attr(target_os = "windows", allow(dead_code))]
pub fn window_in_front(visible: bool, minimized: bool, focused: bool) -> bool {
    visible && !minimized && focused
}

/// Windows:前台窗口是不是本进程的、而且看得见(主窗口、它弹出的对话框都算)。
///
/// 直接问 `GetForegroundWindow`,不用窗口的 `is_focused()`:主窗口在前台时键盘焦点
/// 在 WebView2 的子窗口上,顶层窗口自己记的「有没有焦点」不一定准。藏着的窗口不算
/// (`IsWindowVisible`);录音胶囊是 WS_EX_NOACTIVATE,本来就不会是前台。
#[cfg(target_os = "windows")]
pub fn foreground_is_this_process() -> bool {
    use std::ffi::c_void;
    #[link(name = "user32")]
    extern "system" {
        fn GetForegroundWindow() -> *mut c_void;
        fn IsWindowVisible(hwnd: *mut c_void) -> i32;
        fn GetWindowThreadProcessId(hwnd: *mut c_void, process_id: *mut u32) -> u32;
    }
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() || IsWindowVisible(hwnd) == 0 {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        pid == std::process::id()
    }
}

/// `auto-input` 事件的载荷:自动输出做完了没有,前端据此弹提示。
/// App.vue 按 `kind` 认,改名要两边一起改。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AutoInputReport {
    /// 已经粘贴 / 逐字输入到前台窗口。
    Inserted,
    /// 「只复制」:已经放进剪贴板。
    Copied,
    /// 本应用的窗口在前台,没有输入。
    AppInFront,
    /// 输入失败(最常见是 macOS 上缺「辅助功能」权限)。
    Failed { message: String },
}

/// Type text into the currently focused window.
pub fn type_text(text: &str) -> Result<(), String> {
    if text.is_empty() {
        return Ok(());
    }

    // macOS:没有「辅助功能」权限时 enigo 投出的 CGEvent 会被系统直接丢弃,
    // text() 仍然返回 Ok——转录成功、日志干净,但目标窗口里什么都没出现。
    // 这里提前拦截,把静默失败变成明确的错误。
    check_accessibility_permission()?;

    let mut enigo = Enigo::new(&Default::default()).map_err(|e| {
        tr!(
            "创建键盘模拟器失败: {}",
            "Couldn't create the keyboard simulator: {}",
            e
        )
    })?;

    // Type the text character by character using enigo's text() method.
    // This simulates real keyboard input to the active window.
    enigo
        .text(text)
        .map_err(|e| tr!("模拟输入失败: {}", "Simulated typing failed: {}", e))?;

    Ok(())
}

/// 模拟一次「粘贴」快捷键(macOS 上 Cmd+V,其它平台 Ctrl+V)。
///
/// 剪贴板由调用方先写好、事后还原(见 `lib.rs` 的 `deliver_text`)。
pub fn press_paste() -> Result<(), String> {
    check_accessibility_permission()?;
    let mut enigo = Enigo::new(&Default::default()).map_err(|e| {
        tr!(
            "创建键盘模拟器失败: {}",
            "Couldn't create the keyboard simulator: {}",
            e
        )
    })?;
    #[cfg(target_os = "macos")]
    let modifier = Key::Meta;
    #[cfg(not(target_os = "macos"))]
    let modifier = Key::Control;
    enigo
        .key(modifier, Direction::Press)
        .map_err(|e| tr!("模拟粘贴失败: {}", "Simulated paste failed: {}", e))?;
    let clicked = enigo.key(Key::Unicode('v'), Direction::Click);
    // 无论点 V 成没成,修饰键都得松开,否则用户的 Cmd / Ctrl 会一直「按着」。
    let released = enigo.key(modifier, Direction::Release);
    clicked.map_err(|e| tr!("模拟粘贴失败: {}", "Simulated paste failed: {}", e))?;
    released.map_err(|e| tr!("模拟粘贴失败: {}", "Simulated paste failed: {}", e))?;
    Ok(())
}

/// 自动输入前的辅助功能权限闸门。
///
/// 第一次发现没有权限时弹一次系统引导窗口(这正是用户真正需要它的时刻),
/// 之后只返回错误,不再反复弹窗骚扰。非 macOS 平台永远放行。
fn check_accessibility_permission() -> Result<(), String> {
    if crate::permissions::accessibility_status().is_granted() {
        return Ok(());
    }

    // 只弹一次:每转录一句就弹一次窗会让人抓狂。
    static PROMPTED: std::sync::Once = std::sync::Once::new();
    PROMPTED.call_once(crate::permissions::request_accessibility);

    Err(t(
        "未获得「辅助功能」权限,无法把文字输入到其他窗口。请到「系统设置 → 隐私与安全性 → 辅助功能」中勾选 Voice Input(改动后可能需要重启本应用)。",
        "No Accessibility permission, so text can't be typed into other windows. Turn on Voice Input in System Settings → Privacy & Security → Accessibility (you may need to restart the app afterwards).",
    )
    .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 这次的 bug:开机自启、主窗口从没显示过。操作系统说前台是别的应用(比如记事本),
    /// 就该输入 —— 以前前端问的是 webview 的 `document.hasFocus()`,它说 true,于是跳过了。
    #[test]
    fn delivers_when_another_app_is_in_front() {
        for method in [InputMethod::Paste, InputMethod::Type, InputMethod::Copy] {
            assert_eq!(decide_auto_output(true, method, false), AutoOutput::Deliver);
        }
    }

    #[test]
    fn skips_when_this_app_is_in_front_unless_copy_only() {
        assert_eq!(
            decide_auto_output(true, InputMethod::Paste, true),
            AutoOutput::SkipAppInFront
        );
        assert_eq!(
            decide_auto_output(true, InputMethod::Type, true),
            AutoOutput::SkipAppInFront
        );
        // 只复制不碰任何窗口:主窗口在前台也照样复制。
        assert_eq!(
            decide_auto_output(true, InputMethod::Copy, true),
            AutoOutput::Deliver
        );
    }

    #[test]
    fn off_means_off() {
        for method in [InputMethod::Paste, InputMethod::Type, InputMethod::Copy] {
            for in_front in [false, true] {
                assert_eq!(decide_auto_output(false, method, in_front), AutoOutput::Off);
            }
        }
    }

    /// 藏着的窗口(哪怕它还以为自己有焦点)、最小化的窗口都不算在前台。
    #[test]
    fn hidden_or_minimized_window_is_not_in_front() {
        assert!(window_in_front(true, false, true));
        assert!(!window_in_front(false, false, true));
        assert!(!window_in_front(true, true, true));
        assert!(!window_in_front(true, false, false));
    }

    /// App.vue 按这几个 `kind` 弹提示,形状变了前端就认不出来了。
    #[test]
    fn report_payload_shape_matches_frontend() {
        use serde_json::json;
        let v = |r: AutoInputReport| serde_json::to_value(r).unwrap();
        assert_eq!(v(AutoInputReport::Inserted), json!({ "kind": "inserted" }));
        assert_eq!(v(AutoInputReport::Copied), json!({ "kind": "copied" }));
        assert_eq!(v(AutoInputReport::AppInFront), json!({ "kind": "app_in_front" }));
        assert_eq!(
            v(AutoInputReport::Failed { message: "x".into() }),
            json!({ "kind": "failed", "message": "x" })
        );
    }

    /// 测试进程自己没有窗口,前台不可能是它的。主要是确认 user32 的几个函数链接得上、
    /// 调用不出事(Windows CI 上跑)。
    #[cfg(target_os = "windows")]
    #[test]
    fn foreground_is_not_the_test_process() {
        // caret_edit.rs 的测试会开真的窗口,那时前台就是测试进程。
        let _alone = crate::caret_edit::on_screen();
        assert!(!foreground_is_this_process());
    }
}
