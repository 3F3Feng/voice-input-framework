//! 候选条:一句话打进别的应用之后,有没把握的词时在那个词旁边弹一小条,列出别的写法,点一下就把
//! 已经打进去的字换掉(词语备选第 4 阶段,docs/context-and-alternatives.md)。先只有 Windows。
//!
//! - **不抢焦点**:和录音胶囊一样是 `focusable(false)` 的窗口,光标留在原来的输入框里。
//! - **弹之前**先核对输入框里光标前就是刚打进去的那句([`caret_edit::measure`]),顺便量出位置;读不到
//!   文字的应用(微信)没法核对,放在系统光标旁边,没有就放屏幕底下。
//! - **收起**:[`LINGER`] 之后(鼠标在上面时不算)、用户碰了键盘或点了别处(input_watch.rs)、换了窗口、
//!   开始说下一句。
//! - **换字**:选中那个词,用平常粘贴的那条路贴上备选,光标放回句尾。任何一步对不上就不碰目标窗口,
//!   把改好的整句放进剪贴板并提示。历史、下一句的前文跟着换。
//!
//! 页面是 public/alternatives.html。它自己来问要显示什么(`alternatives_popup_state`),不靠事件:
//! 事件要给这个窗口单独开权限,而且页面没加载好之前发的它收不到。
#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use serde::Serialize;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::alternatives::Alternative;
use crate::caret_edit::Rect;
use crate::context::Foreground;

/// 没人理它时停多久。
const LINGER: Duration = Duration::from_secs(6);
/// 鼠标在上面、或者刚换过一处之后,至少再留多久:给人改主意、接着换下一处。
const LINGER_AFTER_USE: Duration = Duration::from_secs(3);

/// 正弹着的那一条。
struct Active {
    id: u64,
    window: Foreground,
    /// 目标窗口的句柄。
    target: isize,
    /// 打进去的那句(不含和前一句之间补的标点)。
    text: String,
    /// 补在前面的标点。
    separator: String,
    alternatives: Vec<Alternative>,
    until: Instant,
    /// 正在换:先别收起,也别再接一次点击。
    busy: bool,
}

static ACTIVE: Mutex<Option<Active>> = Mutex::new(None);

/// 页面上的一行:没把握的词、它前后的几个字、别的写法。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Row {
    /// 这一处在句子里的位置,选的时候带回来。
    start: usize,
    before: String,
    word: String,
    after: String,
    options: Vec<String>,
}

/// 词前后各带几个字:光一个「瑞」看不出是哪儿的。
const AROUND: usize = 3;

fn rows(text: &str, alternatives: &[Alternative]) -> Vec<Row> {
    let chars: Vec<char> = text.chars().collect();
    let piece = |from: usize, to: usize| -> String {
        chars[from..to]
            .iter()
            .map(|c| if c.is_control() { ' ' } else { *c })
            .collect()
    };
    alternatives
        .iter()
        .filter(|a| a.start < a.end && a.end <= chars.len())
        .map(|a| Row {
            start: a.start,
            before: piece(a.start.saturating_sub(AROUND), a.start),
            word: piece(a.start, a.end),
            after: piece(a.end, (a.end + AROUND).min(chars.len())),
            options: a.options.clone(),
        })
        .collect()
}

// 下面几个数和 alternatives.html 的样式对着算,改一边要改另一边。
const FONT: f64 = 14.0;
const ROW_HEIGHT: f64 = 32.0;
const FRAME: f64 = 10.0;

/// 窗口多大,逻辑像素。窗口外圈是透明的话,用户点光标旁边会点在它上面,所以按内容算,宁可略宽
/// (页面会撑满窗口)。
fn size_of(rows: &[Row]) -> (f64, f64) {
    let wide = |s: &str| -> f64 {
        s.chars()
            .map(|c| if c.is_ascii() { FONT * 0.62 } else { FONT })
            .sum()
    };
    let width = rows
        .iter()
        .map(|r| {
            let options: f64 = r.options.iter().map(|o| wide(o) + 28.0).sum();
            // 左右边距、箭头、右边的关闭按钮
            wide(&r.before) + wide(&r.word) + wide(&r.after) + options + 20.0 + 30.0 + 30.0
        })
        .fold(120.0, f64::max);
    (width.min(640.0).ceil(), rows.len() as f64 * ROW_HEIGHT + FRAME)
}

/// 放在 `anchor`(那个词)下面;底下放不开就放上面;左右不出屏幕的可用范围 `area`。物理像素。
fn place(anchor: &Rect, size: (i32, i32), area: &Rect) -> (i32, i32) {
    const GAP: i32 = 6;
    let (width, height) = size;
    let below = anchor.bottom + GAP;
    let y = if below + height <= area.bottom {
        below
    } else {
        anchor.top - GAP - height
    };
    (
        anchor.left.min(area.right - width).max(area.left),
        y.min(area.bottom - height).max(area.top),
    )
}

#[tauri::command]
pub async fn alternatives_popup_state() -> Vec<Row> {
    ACTIVE
        .lock()
        .ok()
        .and_then(|a| a.as_ref().map(|a| rows(&a.text, &a.alternatives)))
        .unwrap_or_default()
}

/// 用户点了 `start` 处那个词的 `option`。返回换完之后要显示的;没换成时已经收起了,返回空的。
#[tauri::command]
pub async fn alternatives_popup_choose(
    app: tauri::AppHandle,
    start: usize,
    option: String,
) -> Vec<Row> {
    #[cfg(target_os = "windows")]
    imp::choose(&app, start, &option).await;
    #[cfg(not(target_os = "windows"))]
    let _ = (app, start, option);
    alternatives_popup_state().await
}

#[tauri::command]
pub async fn alternatives_popup_close(app: tauri::AppHandle) {
    close(&app);
}

/// 收起。没弹着时什么都不做。
pub fn close(app: &tauri::AppHandle) {
    #[cfg(target_os = "windows")]
    imp::close(app);
    #[cfg(not(target_os = "windows"))]
    let _ = app;
}

/// 一句话刚打进 `window`,有没把握的词:弹出候选条。`separator` 是补在这句前面的标点。
/// 不合适弹(读得到、但输入框里不是这句;用户已经接着动手了)时不弹,历史里照样能换。
pub async fn offer(
    app: &tauri::AppHandle,
    window: &Foreground,
    separator: &str,
    text: &str,
    alternatives: Vec<Alternative>,
) {
    #[cfg(target_os = "windows")]
    imp::offer(app, window, separator, text, alternatives).await;
    #[cfg(not(target_os = "windows"))]
    let _ = (app, window, separator, text, alternatives);
}

#[cfg(target_os = "windows")]
mod imp {
    use super::*;
    use crate::alternatives;
    use crate::caret_edit::{self, Spot, Step};
    use crate::{clipboard_busy, config, context, history, input, input_watch};
    use crate::{log_info, log_warn};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tauri::{window::Color, Manager, WebviewWindowBuilder};
    use tauri_plugin_clipboard_manager::ClipboardExt;

    static NEXT_ID: AtomicU64 = AtomicU64::new(1);

    /// 每一条用自己的窗口名:关窗是异步的,同名的马上再建会失败。
    fn label(id: u64) -> String {
        format!("alternatives-{id}")
    }

    pub fn close(app: &tauri::AppHandle) {
        let Some(active) = ACTIVE.lock().ok().and_then(|mut a| a.take()) else {
            return;
        };
        input_watch::set_own_area(None);
        if let Some(window) = app.get_webview_window(&label(active.id)) {
            let _ = window.close();
        }
    }

    pub async fn offer(
        app: &tauri::AppHandle,
        window: &Foreground,
        separator: &str,
        text: &str,
        found: Vec<Alternative>,
    ) {
        close(app);
        let found = alternatives::fitting(found, text);
        let target = caret_edit::foreground_window();
        let Some(first) = found.first() else {
            return;
        };
        let spot = Spot::of(text, first);
        let measured = measure(spot.clone()).await;
        // 只记弹没弹、为什么,不记是哪些词。
        let word_at = match measured {
            Step::Done(at) => at,
            Step::Unreadable if caret_edit::keys_can_reach(&window.app, &spot) => None,
            Step::Unreadable => {
                log_info!("[alternatives] 没弹候选条({}):读不到输入框", window.app);
                return;
            }
            Step::Different => {
                log_info!(
                    "[alternatives] 没弹候选条({}):输入框里光标前不是刚打进去的那句",
                    window.app
                );
                return;
            }
        };
        // 快捷键不算「碰过」,所以正在说下一句要另外看。
        let talking = app
            .state::<crate::AppState>()
            .recorder
            .lock()
            .is_ok_and(|r| r.is_recording());
        if target == 0
            || talking
            || caret_edit::foreground_window() != target
            || !input_watch::untouched()
        {
            log_info!("[alternatives] 没弹候选条:用户已经接着动手了");
            return;
        }

        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        let size = size_of(&rows(text, &found));
        let spots = found.len();
        if let Ok(mut active) = ACTIVE.lock() {
            *active = Some(Active {
                id,
                window: window.clone(),
                target,
                text: text.to_string(),
                separator: separator.to_string(),
                alternatives: found,
                until: Instant::now() + LINGER,
                busy: false,
            });
        }
        if let Err(e) = show(app, id, target, word_at, size) {
            log_warn!("[alternatives] 候选条窗口没建起来: {}", e);
            close(app);
            return;
        }
        log_info!(
            "[alternatives] 弹出候选条({} 处,{})",
            spots,
            match measured {
                Step::Done(Some(_)) => "在词旁边",
                Step::Done(None) => "核对过,应用没说词在哪",
                _ => "读不到输入框,换的时候用方向键选",
            }
        );
        let app = app.clone();
        tauri::async_runtime::spawn(async move { watch(app, id).await });
    }

    async fn measure(spot: Spot) -> Step<Option<Rect>> {
        tauri::async_runtime::spawn_blocking(move || caret_edit::measure(&spot))
            .await
            .unwrap_or(Step::Different)
    }

    /// 建窗口,摆好位置再显示。
    fn show(
        app: &tauri::AppHandle,
        id: u64,
        target: isize,
        word_at: Option<Rect>,
        size: (f64, f64),
    ) -> Result<(), String> {
        let anchor = word_at.or_else(|| caret_edit::system_caret(target));
        // 在哪块屏幕上:词(或光标、目标窗口)左上角在的那块。
        let about = anchor
            .or_else(|| caret_edit::window_rect(target))
            .unwrap_or(Rect { left: 0, top: 0, right: 0, bottom: 0 });
        let monitors = app.available_monitors().map_err(|e| e.to_string())?;
        let (x, y) = ((about.left + about.right) / 2, (about.top + about.bottom) / 2);
        let monitor = monitors
            .iter()
            .find(|m| {
                let (at, size) = (m.position(), m.size());
                Rect {
                    left: at.x,
                    top: at.y,
                    right: at.x + size.width as i32,
                    bottom: at.y + size.height as i32,
                }
                .contains(x, y)
            })
            .or(monitors.first())
            .ok_or("找不到屏幕")?;
        let scale = monitor.scale_factor();
        let work = monitor.work_area();
        let area = Rect {
            left: work.position.x,
            top: work.position.y,
            right: work.position.x + work.size.width as i32,
            bottom: work.position.y + work.size.height as i32,
        };
        let pixels = (
            (size.0 * scale).ceil() as i32,
            (size.1 * scale).ceil() as i32,
        );
        // 不知道光标在哪:放在录音胶囊待过的地方,用户刚看过那里。
        let anchor = anchor.unwrap_or_else(|| {
            let middle = (area.left + area.right - pixels.0) / 2;
            let bottom = area.bottom - (56.0 * scale) as i32;
            Rect { left: middle, top: bottom, right: middle, bottom }
        });
        let (left, top) = place(&anchor, pixels, &area);

        let lang = if crate::i18n::is_en() { "en" } else { "zh" };
        let window = WebviewWindowBuilder::new(
            app,
            label(id),
            tauri::WebviewUrl::App("alternatives.html".into()),
        )
        .inner_size(size.0, size.1)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .shadow(false)
        // 绝不能拿焦点,理由见 indicator.rs。先不显示:位置要按物理像素摆(几块屏幕缩放不同时,
        // 建窗口用的逻辑坐标会算错),而 `show()` 在 Windows 上会激活窗口。
        .focused(false)
        .focusable(false)
        .visible(false)
        .initialization_script(format!("window.__VIF_LANG = '{lang}';"))
        .title("")
        .transparent(true)
        .build()
        .map_err(|e| e.to_string())?;
        let _ = window.set_background_color(Some(Color(0, 0, 0, 0)));

        let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as *mut c_void;
        input_watch::set_own_area(Some(Rect {
            left,
            top,
            right: left + pixels.0,
            bottom: top + pixels.1,
        }));
        show_without_focus(hwnd, (left, top), pixels);
        Ok(())
    }

    fn show_without_focus(hwnd: *mut c_void, at: (i32, i32), size: (i32, i32)) {
        #[link(name = "user32")]
        extern "system" {
            fn SetWindowPos(
                hwnd: *mut c_void,
                after: *mut c_void,
                x: i32,
                y: i32,
                width: i32,
                height: i32,
                flags: u32,
            ) -> i32;
        }
        const TOPMOST: *mut c_void = -1isize as *mut c_void;
        const NO_ACTIVATE: u32 = 0x0010;
        const SHOW: u32 = 0x0040;
        // 第一次挪到缩放不同的屏幕上时,窗口会按那块屏幕自己改一次大小,所以摆两次。
        for flags in [NO_ACTIVATE, NO_ACTIVATE | SHOW] {
            unsafe {
                SetWindowPos(hwnd, TOPMOST, at.0, at.1, size.0, size.1, flags);
            }
        }
    }

    /// 看着什么时候该收起。
    async fn watch(app: tauri::AppHandle, id: u64) {
        loop {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let over = {
                let Ok(mut active) = ACTIVE.lock() else {
                    return;
                };
                let Some(active) = active.as_mut().filter(|a| a.id == id) else {
                    return;
                };
                let now = Instant::now();
                if active.busy {
                    active.until = active.until.max(now + LINGER_AFTER_USE);
                    continue;
                }
                if input_watch::cursor_in_own_area() {
                    active.until = active.until.max(now + LINGER_AFTER_USE);
                }
                let moved_on = caret_edit::foreground_window() != active.target
                    && !caret_edit::own_window_in_front();
                now >= active.until || moved_on || !input_watch::untouched()
            };
            if over {
                close(&app);
                return;
            }
        }
    }

    pub async fn choose(app: &tauri::AppHandle, start: usize, option: &str) {
        let (id, window, target, text, separator, list) = {
            let Ok(mut active) = ACTIVE.lock() else {
                return;
            };
            let Some(active) = active.as_mut().filter(|a| !a.busy) else {
                return;
            };
            active.busy = true;
            (
                active.id,
                active.window.clone(),
                active.target,
                active.text.clone(),
                active.separator.clone(),
                active.alternatives.clone(),
            )
        };
        let old = list.iter().find(|a| a.start == start);
        let (Some(old), Some((new_text, new_list))) =
            (old, alternatives::choose(&text, &list, start, option))
        else {
            finish(id, |_| {});
            return;
        };
        let spot = Spot::of(&text, old);
        match replace(app, &window, target, &spot, option).await {
            Ok(how) => {
                log_info!("[alternatives] 换好了({},{})", window.app, how);
                let whole = format!("{separator}{new_text}");
                context::finish_output(&window, &whole);
                context::replace_output(&window, &format!("{separator}{text}"), &whole);
                history::choose_in_latest(app, &text, start, option);
                // 「碰过没有」刚重新开始看,等轮询线程看过一眼再说。
                tokio::time::sleep(Duration::from_millis(40)).await;
                finish(id, |active| {
                    active.text = new_text;
                    active.alternatives = new_list;
                    active.until = Instant::now() + LINGER_AFTER_USE;
                });
            }
            Err(why) => {
                log_warn!("[alternatives] 没换成({}):{}", window.app, why);
                history::choose_in_latest(app, &text, start, option);
                close(app);
                crate::wait_for_clipboard().await;
                let message = if app.clipboard().write_text(new_text).is_ok() {
                    crate::i18n::t("没换成,改好的在剪贴板", "Not changed; copied instead")
                } else {
                    crate::i18n::t("没换成", "Couldn't change it")
                };
                crate::notify(app, message);
            }
        }
    }

    fn finish(id: u64, change: impl FnOnce(&mut Active)) {
        if let Ok(mut active) = ACTIVE.lock() {
            if let Some(active) = active.as_mut().filter(|a| a.id == id) {
                change(active);
                active.busy = false;
            }
        }
    }

    /// 把已经打进去的那个词换成 `option`。成了返回用的什么办法,没成返回为什么(都只写日志)。
    async fn replace(
        app: &tauri::AppHandle,
        window: &Foreground,
        target: isize,
        spot: &Spot,
        option: &str,
    ) -> Result<&'static str, &'static str> {
        /// 按键送到、应用处理完大约要多久。
        const KEYS_SETTLE: Duration = Duration::from_millis(60);

        if caret_edit::foreground_window() != target {
            caret_edit::bring_back(target);
            tokio::time::sleep(Duration::from_millis(80)).await;
            if caret_edit::foreground_window() != target {
                return Err("前台不是原来的窗口了");
            }
        }
        if !input_watch::untouched() {
            return Err("用户动过键盘鼠标");
        }
        // 从这里起是我们自己在按键。
        context::begin_output();
        let at = spot.clone();
        let selected = blocking(move || caret_edit::select(&at)).await;
        let by_keys = match selected {
            Some(Step::Done(())) => false,
            Some(Step::Unreadable) if caret_edit::keys_can_reach(&window.app, spot) => {
                let at = spot.clone();
                let sent = crate::on_main_thread(app, move || {
                    caret_edit::select_by_keys(&at);
                    Ok(())
                });
                sent.await.map_err(|_| "按键没送出去")?;
                tokio::time::sleep(KEYS_SETTLE).await;
                true
            }
            Some(Step::Unreadable) => return Err("读不到输入框"),
            _ => return Err("输入框里光标前不是刚打进去的那句"),
        };

        let pasted = put(app, target, option).await;
        let after = spot.after.chars().count();
        if by_keys {
            tokio::time::sleep(KEYS_SETTLE * 2).await;
            // 没贴成时词还选中着,→ 先把选中取消(停在词尾),再往后走。
            let presses = if pasted.is_ok() { after } else { after + 1 };
            let _ = right(app, presses).await;
            pasted?;
            return Ok("方向键");
        }
        if let Err(why) = pasted {
            let at = spot.clone();
            let _ = blocking(move || caret_edit::deselect(&at)).await;
            return Err(why);
        }
        let new = spot.with_word(option);
        match blocking(move || caret_edit::settle(&new)).await {
            Some(Step::Done(true)) => Ok("UI Automation"),
            Some(Step::Done(false)) => {
                let _ = right(app, after).await;
                Ok("UI Automation,光标用方向键放回句尾")
            }
            // 贴了,但没看到它出现:不能说换好了。
            _ => Err("贴上去之后没看到新的词"),
        }
    }

    async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        tauri::async_runtime::spawn_blocking(f).await.ok()
    }

    async fn right(app: &tauri::AppHandle, times: usize) -> Result<(), String> {
        if times == 0 {
            return Ok(());
        }
        crate::on_main_thread(app, move || {
            caret_edit::keys_right(times);
            Ok(())
        })
        .await
    }

    /// 把 `option` 送进当前选区,按用户设的输入方式。粘贴的话半秒后在后台还原剪贴板:等着它的话,
    /// 光标迟迟回不到句尾,用户接着打的字会落在句子中间。
    async fn put(
        app: &tauri::AppHandle,
        target: isize,
        option: &str,
    ) -> Result<(), &'static str> {
        let method = app
            .state::<crate::AppState>()
            .config
            .lock()
            .map(|c| c.ui.input_method)
            .unwrap_or_default();
        let still_there = move || caret_edit::foreground_window() == target;
        if method == config::InputMethod::Type {
            let typed = option.to_string();
            let sent = crate::on_main_thread(app, move || {
                if !still_there() {
                    return Ok(false);
                }
                input::type_text(&typed).map(|()| true)
            });
            return match sent.await {
                Ok(true) => Ok(()),
                Ok(false) => Err("前台不是原来的窗口了"),
                Err(_) => Err("模拟输入失败"),
            };
        }
        crate::wait_for_clipboard().await;
        if clipboard_busy::holder().is_some() {
            return Err("剪贴板被别的程序占着");
        }
        let previous = app.clipboard().read_text().ok();
        app.clipboard()
            .write_text(option.to_string())
            .map_err(|_| "写不了剪贴板")?;
        tokio::time::sleep(Duration::from_millis(60)).await;
        let pressed = crate::paste_when_free(app, still_there).await;
        if let Some(previous) = previous {
            let app = app.clone();
            let ours = option.to_string();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(500)).await;
                // 这半秒里剪贴板换了别的东西,就别盖掉。
                if app.clipboard().read_text().ok().as_deref() == Some(ours.as_str()) {
                    let _ = app.clipboard().write_text(previous);
                }
            });
        }
        match pressed {
            Ok(true) => Ok(()),
            Ok(false) => Err("没有粘贴(窗口换了或者剪贴板被占着)"),
            Err(_) => Err("模拟粘贴失败"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alt(start: usize, end: usize, options: &[&str]) -> Alternative {
        Alternative {
            start,
            end,
            text: String::new(),
            options: options.iter().map(|o| o.to_string()).collect(),
            source: String::new(),
        }
    }

    #[test]
    fn a_row_shows_the_word_with_a_little_around_it() {
        let got = rows("👍把这个任务\n指派给王瑞。", &[alt(11, 12, &["睿", "锐"]), alt(1, 2, &["吧"])]);
        assert_eq!(
            got,
            vec![
                Row {
                    start: 11,
                    before: "派给王".into(),
                    word: "瑞".into(),
                    after: "。".into(),
                    options: vec!["睿".into(), "锐".into()],
                },
                Row {
                    start: 1,
                    before: "👍".into(),
                    word: "把".into(),
                    after: "这个任".into(),
                    options: vec!["吧".into()],
                },
            ]
        );
        // 越界的跳过,不能崩
        assert!(rows("短", &[alt(3, 5, &["长"])]).is_empty());
        // 换行显示成空格
        assert_eq!(rows("好\n瑞", &[alt(2, 3, &["睿"])])[0].before, "好 ");
    }

    /// alternatives.html 按这几个名字取。
    #[test]
    fn the_page_gets_these_fields() {
        let row = &rows("王瑞", &[alt(1, 2, &["睿"])])[0];
        assert_eq!(
            serde_json::to_value(row).unwrap(),
            serde_json::json!({"start": 1, "before": "王", "word": "瑞", "after": "", "options": ["睿"]})
        );
    }

    #[test]
    fn the_window_grows_with_what_it_shows() {
        let one = rows("给王瑞。", &[alt(2, 3, &["睿"])]);
        let more = rows("给王瑞。", &[alt(1, 2, &["汪"]), alt(2, 3, &["睿", "锐", "蕊"])]);
        assert!(size_of(&more).0 > size_of(&one).0);
        assert_eq!(size_of(&more).1 - size_of(&one).1, ROW_HEIGHT);
        let long = rows("瑞", &[alt(0, 1, &["很长".repeat(60).as_str()])]);
        assert_eq!(size_of(&long).0, 640.0);
    }

    #[test]
    fn goes_under_the_word_or_above_it_at_the_bottom_of_the_screen() {
        let screen = Rect { left: 0, top: 0, right: 1920, bottom: 1040 };
        let word = |left: i32, top: i32| Rect { left, top, right: left + 20, bottom: top + 20 };
        assert_eq!(place(&word(500, 300), (200, 42), &screen), (500, 326));
        // 聊天框在屏幕底下:放到上面
        assert_eq!(place(&word(500, 1000), (200, 42), &screen), (500, 952));
        // 靠右边:往左收
        assert_eq!(place(&word(1900, 300), (200, 42), &screen).0, 1720);
        // 左边那块屏幕,坐标是负的
        let left = Rect { left: -1920, top: 0, right: 0, bottom: 1040 };
        assert_eq!(place(&word(-1900, 300), (200, 42), &left), (-1900, 326));
    }
}
