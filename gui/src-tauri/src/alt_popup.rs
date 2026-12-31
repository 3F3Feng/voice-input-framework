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
//! **要快**:字一进去就弹,不等剪贴板还原。窗口只有一个,第一次录音时建好就留着,不弹时藏起来
//! ([`prepare`])—— 现建一个要 200 ms 上下。
//!
//! 页面是 public/alternatives.html。要显示什么由这边直接推给它,它刚加载好时也会自己来问一次
//! (`alternatives_popup_state`)。窗口多大由**页面量好了报过来**(`alternatives_popup_fit`),报了才
//! 显示:系统设置里的「文本大小」会让网页整个放大,按字数算的窗口装不下,边上的东西会被切掉。
#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use serde::Serialize;
use std::sync::{Arc, Mutex};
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
    /// 放在什么旁边:那个词,或者估的地方。都不知道时 None。
    anchor: Option<Rect>,
    /// 页面报过来的大小,物理像素。没报过就还没显示。
    size: Option<(i32, i32)>,
    /// 字是什么时候贴进去的,写日志用。
    since: Instant,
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

/// 页面要显示的。没弹着时 `id` 是 0、没有行。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct View {
    id: u64,
    english: bool,
    rows: Vec<Row>,
}

fn view() -> View {
    let Ok(active) = ACTIVE.lock() else {
        return View::default();
    };
    active.as_ref().map_or_else(View::default, |a| View {
        id: a.id,
        english: crate::i18n::is_en(),
        rows: rows(&a.text, &a.alternatives),
    })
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
pub async fn alternatives_popup_state() -> View {
    view()
}

/// 页面画好了 `id` 那一条,要这么大(物理像素):摆好位置,显示。
#[tauri::command]
pub async fn alternatives_popup_fit(app: tauri::AppHandle, id: u64, width: f64, height: f64) {
    #[cfg(target_os = "windows")]
    imp::fit(&app, id, (width.ceil() as i32, height.ceil() as i32));
    #[cfg(not(target_os = "windows"))]
    let _ = (app, id, width, height);
}

/// 用户点了 `start` 处那个词的 `option`。返回换完之后要显示的;没换成时已经收起了,返回空的。
#[tauri::command]
pub async fn alternatives_popup_choose(
    app: tauri::AppHandle,
    start: usize,
    option: String,
) -> View {
    #[cfg(target_os = "windows")]
    imp::choose(&app, start, &option).await;
    #[cfg(not(target_os = "windows"))]
    let _ = (app, start, option);
    view()
}

#[tauri::command]
pub async fn alternatives_popup_close(app: tauri::AppHandle) {
    close(&app);
}

/// 先把窗口建好藏着,等会儿要弹时不用现建。录音开始时调:反正要等用户说完。
pub fn prepare(app: &tauri::AppHandle) {
    #[cfg(target_os = "windows")]
    imp::prepare(app);
    #[cfg(not(target_os = "windows"))]
    let _ = app;
}

/// 贴之前光标在屏幕上哪儿。应用说不出那个词在哪时,拿它和贴完之后的光标估一个位置。
#[derive(Clone, Default)]
pub struct CaretBefore(Arc<Mutex<Option<Rect>>>);

impl CaretBefore {
    /// 现在就去问,不等。要在贴之前调。
    pub fn look() -> Self {
        let before = Self::default();
        #[cfg(target_os = "windows")]
        imp::look(before.0.clone());
        before
    }

    fn get(&self) -> Option<Rect> {
        self.0.lock().ok().and_then(|at| *at)
    }
}

/// 收起,还没弹出来的也不弹了。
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
    before: CaretBefore,
) {
    #[cfg(target_os = "windows")]
    imp::offer(app, window, separator, text, alternatives, before).await;
    #[cfg(not(target_os = "windows"))]
    let _ = (app, window, separator, text, alternatives, before);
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
    use tauri::{window::Color, Manager, WebviewWindow, WebviewWindowBuilder};
    use tauri_plugin_clipboard_manager::ClipboardExt;

    const LABEL: &str = "alternatives";
    /// 从开始看用户碰没碰过键盘鼠标,到问得出结果,最少要多久(hotkey.rs 每 10 ms 看一次)。
    const FIRST_LOOK: Duration = Duration::from_millis(40);
    /// 清空页面之后多久再藏窗口:要让它把空的画出来。
    const BLANK: Duration = Duration::from_millis(50);
    /// 页面最多多久要把大小报过来。
    const PAGE_LIMIT: Duration = Duration::from_secs(3);
    /// 弹出来之后过多久再量一次位置:字刚进去时输入框可能还在长高、换行。
    const LOOK_AGAIN: Duration = Duration::from_millis(350);

    /// 现在是第几条。每弹一条、每收一次都加一,还在半路上的那条看到对不上就不弹了。
    static GENERATION: AtomicU64 = AtomicU64::new(0);

    fn next_generation() -> u64 {
        GENERATION.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// 那个窗口,没有就建一个(藏着)。
    async fn window(app: &tauri::AppHandle) -> Result<WebviewWindow, String> {
        // 录音开始时和要弹时可能同时来建。
        static BUILDING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _one_at_a_time = BUILDING.lock().await;
        if let Some(window) = app.get_webview_window(LABEL) {
            return Ok(window);
        }
        let window = WebviewWindowBuilder::new(
            app,
            LABEL,
            tauri::WebviewUrl::App("alternatives.html".into()),
        )
        .inner_size(200.0, 44.0)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .shadow(false)
        // 绝不能拿焦点,理由见 indicator.rs。显示也不用 `show()`:它在 Windows 上会激活窗口。
        .focused(false)
        .focusable(false)
        .visible(false)
        .title("")
        .transparent(true)
        .build()
        .map_err(|e| e.to_string())?;
        let _ = window.set_background_color(Some(Color(0, 0, 0, 0)));
        Ok(window)
    }

    pub fn prepare(app: &tauri::AppHandle) {
        /// 让录音胶囊先出来:建窗口要占着主线程。
        const AFTER_INDICATOR: Duration = Duration::from_millis(400);
        let wanted = app.state::<crate::AppState>().config.lock().is_ok_and(|c| {
            c.ui.alternatives_popup
                && c.ui.auto_input
                && c.ui.context_awareness
                && c.ui.context_read_caret
                && c.ui.input_method != config::InputMethod::Copy
        });
        if !wanted || app.get_webview_window(LABEL).is_some() {
            return;
        }
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(AFTER_INDICATOR).await;
            if let Err(e) = window(&app).await {
                log_warn!("[alternatives] 候选条窗口没建起来: {}", e);
            }
        });
    }

    pub fn close(app: &tauri::AppHandle) {
        next_generation();
        if ACTIVE.lock().ok().and_then(|mut a| a.take()).is_none() {
            return;
        }
        input_watch::set_own_area(None);
        let Some(window) = app.get_webview_window(LABEL) else {
            return;
        };
        // 先清空再藏:藏着的窗口不再画,不清的话下次弹出来头一眼还是这次的内容。
        let _ = window.eval("window.__show && window.__show(null)");
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(BLANK).await;
            // 这一会儿里又弹了新的一条。
            if ACTIVE.lock().is_ok_and(|a| a.is_some()) {
                return;
            }
            if let Ok(hwnd) = window.hwnd() {
                hide(hwnd.0 as *mut c_void);
            }
        });
    }

    pub async fn offer(
        app: &tauri::AppHandle,
        window: &Foreground,
        separator: &str,
        text: &str,
        found: Vec<Alternative>,
        before: CaretBefore,
    ) {
        let since = Instant::now();
        close(app);
        let id = next_generation();
        let outdated = || GENERATION.load(Ordering::SeqCst) != id;
        let found = alternatives::fitting(found, text);
        let target = caret_edit::foreground_window();
        let Some(first) = found.first() else {
            return;
        };
        let spot = Spot::of(text, first);
        let measured = measure(spot.clone()).await;
        if outdated() {
            return;
        }
        // 只记弹没弹、为什么,不记是哪些词。
        let (word_at, how) = match measured {
            Step::Done(at) => (at, "核对过"),
            Step::Unreadable if caret_edit::keys_can_reach(&window.app, &spot) => {
                (None, "核对不了,换的时候用方向键选")
            }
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
        let (anchor, placed) = match word_at {
            Some(at) => (Some(at), "在词旁边"),
            None => {
                let typed: Vec<char> = text.chars().collect();
                let (lead, rest) = typed.split_at(first.start.min(typed.len()));
                let lead: String = separator.chars().chain(lead.iter().copied()).collect();
                let rest: String = rest.iter().collect();
                let before = before.get();
                blocking(move || caret_edit::guess_place(target, before, &lead, &rest))
                    .await
                    .unwrap_or((None, "放在屏幕底下"))
            }
        };
        // 「碰过没有」刚开始看,等轮询线程看过一眼;微信那样一问就说读不到的,走到这儿太快。
        tokio::time::sleep(FIRST_LOOK.saturating_sub(since.elapsed())).await;
        if outdated() {
            return;
        }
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

        log_info!(
            "[alternatives] 要弹候选条({},{} 处):{},{}",
            window.app,
            found.len(),
            how,
            placed
        );
        if let Ok(mut active) = ACTIVE.lock() {
            *active = Some(Active {
                id,
                window: window.clone(),
                target,
                text: text.to_string(),
                separator: separator.to_string(),
                alternatives: found,
                anchor,
                size: None,
                since,
                until: Instant::now() + PAGE_LIMIT,
                busy: false,
            });
        }
        if let Err(e) = send(app, id).await {
            log_warn!("[alternatives] 候选条没弹出来: {}", e);
            close(app);
            return;
        }
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::join!(watch(&app, id), follow(&app, id, spot));
        });
    }

    pub fn look(into: Arc<Mutex<Option<Rect>>>) {
        /// 粘贴的按键最早在这么久之后送出去(lib.rs 的 `deliver_text`)。比这还慢才问出来的,可能已经是
        /// 贴完之后的位置了。逐字输入时不等这么久,估出来的位置可能偏右一点,不要紧。
        const BEFORE_THE_KEYS: Duration = Duration::from_millis(60);
        let asked = Instant::now();
        tauri::async_runtime::spawn_blocking(move || {
            let at = caret_edit::caret_on_screen(caret_edit::foreground_window());
            if asked.elapsed() < BEFORE_THE_KEYS {
                if let Ok(mut into) = into.lock() {
                    *into = at;
                }
            }
        });
    }

    async fn measure(spot: Spot) -> Step<Option<Rect>> {
        tauri::async_runtime::spawn_blocking(move || caret_edit::measure(&spot))
            .await
            .unwrap_or(Step::Different)
    }

    /// 把内容推给页面。它画好之后来调 [`fit`],那时才显示。
    async fn send(app: &tauri::AppHandle, id: u64) -> Result<(), String> {
        let window = window(app).await?;
        let Some((target, anchor)) = ACTIVE
            .lock()
            .ok()
            .and_then(|a| a.as_ref().filter(|a| a.id == id).map(|a| (a.target, a.anchor)))
        else {
            return Ok(());
        };
        // 先(藏着)挪到要弹的那块屏幕上:几块屏幕缩放不同时,页面要按那块的缩放量大小。
        let size = (200, 44);
        let at = spot_on_screen(app, target, anchor, size)?;
        let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as *mut c_void;
        put_window(hwnd, at, size, false);
        // JSON 就是合法的 JS;页面只把它当文字放进去。窗口刚建、页面还没加载好时这句不起作用,
        // 它加载好了会自己来问。
        let view = serde_json::to_string(&view()).map_err(|e| e.to_string())?;
        window
            .eval(format!("window.__show && window.__show({view})"))
            .map_err(|e| e.to_string())
    }

    /// 页面说要这么大:摆好,显示。换了词、挪到缩放不同的屏幕上之后还会再来。
    pub fn fit(app: &tauri::AppHandle, id: u64, size: (i32, i32)) {
        let first = {
            let Ok(mut active) = ACTIVE.lock() else {
                return;
            };
            let Some(active) = active.as_mut().filter(|a| a.id == id) else {
                return;
            };
            let first = active.size.is_none();
            active.size = Some(size);
            if first {
                active.until = Instant::now() + LINGER;
            }
            first.then_some(active.since)
        };
        if let Err(e) = lay_out(app, id) {
            log_warn!("[alternatives] 候选条没弹出来: {}", e);
            close(app);
            return;
        }
        if let Some(since) = first {
            log_info!(
                "[alternatives] 弹出来了,贴完之后 {} ms,{}×{}",
                since.elapsed().as_millis(),
                size.0,
                size.1
            );
        }
    }

    /// 按现在的位置和大小摆好,显示。
    fn lay_out(app: &tauri::AppHandle, id: u64) -> Result<(), String> {
        let Some((target, anchor, size)) = ACTIVE.lock().ok().and_then(|a| {
            let active = a.as_ref().filter(|a| a.id == id)?;
            Some((active.target, active.anchor, active.size?))
        }) else {
            return Ok(());
        };
        let window = app.get_webview_window(LABEL).ok_or("窗口没了")?;
        let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as *mut c_void;
        let (left, top) = spot_on_screen(app, target, anchor, size)?;
        input_watch::set_own_area(Some(Rect {
            left,
            top,
            right: left + size.0,
            bottom: top + size.1,
        }));
        put_window(hwnd, (left, top), size, true);
        Ok(())
    }

    /// 弹出来之后再量一次:输入框长高、换行了,词就不在原来的地方了。
    async fn follow(app: &tauri::AppHandle, id: u64, spot: Spot) {
        tokio::time::sleep(LOOK_AGAIN).await;
        // 换过词了,或者正在换:量的那个词已经不在了。
        let still = |a: &Active| a.id == id && !a.busy && a.anchor.is_some();
        if !ACTIVE.lock().is_ok_and(|a| a.as_ref().is_some_and(still)) {
            return;
        }
        let Step::Done(Some(now)) = measure(spot).await else {
            return;
        };
        let moved = ACTIVE.lock().is_ok_and(|mut a| {
            a.as_mut().filter(|a| still(a)).is_some_and(|a| {
                let moved = a.anchor != Some(now);
                a.anchor = Some(now);
                moved
            })
        });
        if moved {
            let _ = lay_out(app, id);
        }
    }

    /// `size` 这么大的候选条放在屏幕上哪儿。
    fn spot_on_screen(
        app: &tauri::AppHandle,
        target: isize,
        anchor: Option<Rect>,
        size: (i32, i32),
    ) -> Result<(i32, i32), String> {
        // 在哪块屏幕上:词(或光标、目标窗口)中间在的那块。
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
        let work = monitor.work_area();
        let area = Rect {
            left: work.position.x,
            top: work.position.y,
            right: work.position.x + work.size.width as i32,
            bottom: work.position.y + work.size.height as i32,
        };
        // 不知道光标在哪:放在录音胶囊待过的地方,用户刚看过那里。
        let anchor = anchor.unwrap_or_else(|| {
            let middle = (area.left + area.right - size.0) / 2;
            let bottom = area.bottom - (56.0 * monitor.scale_factor()) as i32;
            Rect { left: middle, top: bottom, right: middle, bottom }
        });
        Ok(place(&anchor, size, &area))
    }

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
    const NO_SIZE: u32 = 0x0001;
    const NO_MOVE: u32 = 0x0002;
    const NO_ORDER: u32 = 0x0004;
    const NO_ACTIVATE: u32 = 0x0010;
    const SHOW: u32 = 0x0040;
    const HIDE: u32 = 0x0080;

    /// 摆在哪、多大(物理像素),要不要显示。不拿焦点。
    fn put_window(hwnd: *mut c_void, at: (i32, i32), size: (i32, i32), show: bool) {
        const TOPMOST: *mut c_void = -1isize as *mut c_void;
        // 第一次挪到缩放不同的屏幕上时,窗口会按那块屏幕自己改一次大小,所以摆两次。
        for flags in [NO_ACTIVATE, NO_ACTIVATE | if show { SHOW } else { 0 }] {
            unsafe {
                SetWindowPos(hwnd, TOPMOST, at.0, at.1, size.0, size.1, flags);
            }
        }
    }

    fn hide(hwnd: *mut c_void) {
        unsafe {
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                NO_SIZE | NO_MOVE | NO_ORDER | NO_ACTIVATE | HIDE,
            );
        }
    }

    /// 看着什么时候该收起。
    async fn watch(app: &tauri::AppHandle, id: u64) {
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
                if now >= active.until && active.size.is_none() {
                    log_warn!("[alternatives] 候选条没弹出来:页面没准备好");
                }
                now >= active.until || moved_on || !input_watch::untouched()
            };
            if over {
                close(app);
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
        // 弹得比这句送完还早:先等剪贴板还原、「刚打进去的是哪句」记好,再动它们。
        crate::wait_for_delivery().await;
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
                // 「碰过没有」刚重新开始看。
                tokio::time::sleep(FIRST_LOOK).await;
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
        assert_eq!(
            serde_json::to_value(View::default()).unwrap(),
            serde_json::json!({"id": 0, "english": false, "rows": []})
        );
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
