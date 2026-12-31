//! 在别的应用的输入框里找到、选中刚打进去的一个词(候选条用,见 alt_popup.rs)。先只有 Windows。
//!
//! 动手之前都先核对:光标前面的文字仍然以刚打进去的那句结尾,而且那个位置上就是那个词。对不上
//! ([`Step::Different`])就什么都不做。读不到文字的应用(微信这类自己画界面的)没法核对,只能按
//! 方向键去选([`keys_can_reach`]、[`select_by_keys`]),由调用方保证用户从打完到现在没碰过键盘鼠标。
//!
//! 粘贴不在这里做:选中之后由 alt_popup.rs 走和平常输入一样的那条路。
#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use crate::alternatives::Alternative;

/// 屏幕上的一块,物理像素。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y)
    }
}

/// 核对时连着词前面多少个字一起看。
const LEAD_CHARS: usize = 12;

/// 刚打进去的那句里的一个词:`before` 是它前面的几个字,`after` 是它后面一直到句尾(也就是光标处)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spot {
    pub before: String,
    pub word: String,
    pub after: String,
}

impl Spot {
    /// `text` 是整句。`alt` 要和它对得上(`alternatives::fitting` 过的)。
    pub fn of(text: &str, alt: &Alternative) -> Self {
        let chars: Vec<char> = text.chars().collect();
        let start = alt.start.min(chars.len());
        let end = alt.end.clamp(start, chars.len());
        Self {
            before: chars[start.saturating_sub(LEAD_CHARS)..start].iter().collect(),
            word: chars[start..end].iter().collect(),
            after: chars[end..].iter().collect(),
        }
    }

    /// 词换成 `option` 之后的同一处。
    pub fn with_word(&self, option: &str) -> Self {
        Self {
            word: option.to_string(),
            ..self.clone()
        }
    }
}

/// 在目标应用里做一步的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step<T> {
    Done(T),
    /// 这个应用读不到输入框里的文字。
    Unreadable,
    /// 读得到,但不是刚打进去的那句(用户改过、发出去了、换了地方),或者没来得及读完。
    Different,
}

/// 读回来的文字和打进去的比之前,先抹平各个应用写法上的差别:换行、不换行空格、嵌入对象的占位符。
fn plain(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\u{A0}', " ")
        .replace('\u{FFFC}', "")
}

/// 按方向键能不能可靠地走到那个词:词后面的字不多、没有换行和表情(按一下不一定走一个),
/// 也不是终端 —— 终端里 Shift+方向键选的不是命令行里的字。
pub fn keys_can_reach(app: &str, spot: &Spot) -> bool {
    const MAX_AWAY: usize = 60;
    const TERMINALS: [&str; 10] = [
        "windowsterminal", "openconsole", "conhost", "cmd", "powershell", "pwsh", "wezterm-gui",
        "alacritty", "mintty", "putty",
    ];
    let app = app.to_lowercase();
    let app = app.strip_suffix(".exe").unwrap_or(&app);
    let one_step_each = |s: &str| {
        s.chars()
            .all(|c| !c.is_control() && (c as u32) < 0x1_0000 && !('\u{FE00}'..='\u{FE0F}').contains(&c))
    };
    !TERMINALS.contains(&app)
        && spot.after.chars().count() <= MAX_AWAY
        && one_step_each(&spot.word)
        && one_step_each(&spot.after)
}

/// 焦点上的这个框(网页元素的 class)是不是代码编辑器,VS Code 那一类。它把字画在别处,这个框是空的,
/// 核对不了,但方向键一下走一个字,能按键去选。VS Code 里的终端(`xterm-helper-textarea`)不算:
/// 在那里按 Shift+← 选不中字。
fn is_code_editor(class: &str) -> bool {
    class
        .split_whitespace()
        .any(|c| c == "native-edit-context" || c == "inputarea")
}

/// 只知道光标在哪时估一下词在哪:光标从 `from` 走到 `to`,中间打出来的是 `lead` 接着 `rest`,
/// `rest` 从哪儿开始。汉字按两个字母宽。折了行、不知道原来在哪,就用光标现在的位置。
fn between_carets(from: Option<Rect>, to: Rect, lead: &str, rest: &str) -> Rect {
    const SAME_LINE: i32 = 2;
    let wide = |s: &str| -> i32 { s.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum() };
    let Some(from) = from.filter(|f| (f.top - to.top).abs() <= SAME_LINE && f.left < to.left) else {
        return to;
    };
    let (before, all) = (wide(lead), wide(lead) + wide(rest));
    if all == 0 {
        return to;
    }
    Rect {
        left: from.left + (to.left - from.left) * before / all,
        ..to
    }
}

/// 连光标在哪都问不出来的应用(微信):放在输入框附近。聊天软件的输入框都在窗口靠下的地方,鼠标停在
/// 那里多半是刚点过它,就放鼠标旁边(让开指针);不然贴着窗口的下边。
fn near_the_box(window: Rect, mouse: Option<(i32, i32)>) -> Rect {
    let height = window.bottom - window.top;
    let lower_part = window.top + height * 3 / 5;
    match mouse.filter(|(x, y)| window.contains(*x, *y) && *y >= lower_part) {
        Some((x, y)) => Rect {
            left: x,
            top: y - 12,
            right: x + 1,
            bottom: y + 20,
        },
        // 窗口底下放不开(最大化了)时会翻到上面去:让开输入框大约占的那一截。
        None => {
            let middle = (window.left + window.right) / 2;
            Rect {
                left: middle,
                top: window.bottom - height / 4,
                right: middle + 1,
                bottom: window.bottom,
            }
        }
    }
}

#[cfg(all(test, target_os = "windows"))]
pub use imp::on_screen;
#[cfg(target_os = "windows")]
pub use imp::{
    bring_back, caret_on_screen, deselect, foreground_window, guess_place, keys_right, measure,
    own_window_in_front, select, select_by_keys, settle, window_rect,
};

#[cfg(target_os = "windows")]
mod imp {
    use super::{between_carets, is_code_editor, near_the_box, plain, Rect, Spot, Step};
    use crate::caret::{connect, pattern, typing_box, with_com, Focus};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use windows::core::Interface;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Ole::SafeArrayDestroy;
    use windows::Win32::System::Variant::{VARIANT, VT_I4};
    use windows::Win32::UI::Accessibility::{
        AccessibleObjectFromWindow, IAccessible, IUIAutomation, IUIAutomationTextPattern, IUIAutomationTextRange, TextPatternRangeEndpoint_End,
        TextPatternRangeEndpoint_Start, TextUnit_Character, UIA_TextPatternId,
    };

    /// 应用反应慢时(Chrome 内核的应用要过一会儿才报新的选区)最多等多久,隔多久看一次。
    const PATIENCE: Duration = Duration::from_millis(400);
    const LOOK_EVERY: Duration = Duration::from_millis(25);
    /// 一步最多做多久(里面最多等三回 [`PATIENCE`])。到点就当没做成,后台那个线程也不许再动手。
    const LIMIT: Duration = Duration::from_millis(1500);

    /// 在单独的线程里对焦点输入框做一步:UI Automation 碰上卡死的应用会挂住。
    /// `f` 真要动手(选中)之前先看第二个参数:已经不等它了就别动。
    fn run<T: Send + 'static>(
        f: impl FnOnce(&IUIAutomationTextPattern, &AtomicBool) -> Step<T> + Send + 'static,
    ) -> Step<T> {
        let gave_up = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let seen = gave_up.clone();
        let spawned = std::thread::Builder::new()
            .name("caret-edit".into())
            .spawn(move || {
                let step = with_com(|| unsafe {
                    let Some(automation) = connect() else {
                        return Step::Different;
                    };
                    // Chrome 内核的程序(VS Code 也是)头一次被问到时界面还没报上来,焦点是个外壳。
                    // 等一等;等不到就当对不上 —— 不能当「读不到」去按方向键,里面可能是终端。
                    let focus = wait_for(|| match typing_box(&automation) {
                        Some(Focus::NotABox) if focus_is_chromium(&automation) => None,
                        other => Some(other),
                    });
                    match focus.flatten() {
                        Some(Focus::Box(element, _)) => {
                            let class = element
                                .CurrentClassName()
                                .map(|class| class.to_string())
                                .unwrap_or_default();
                            if is_code_editor(&class) {
                                return Step::Unreadable;
                            }
                            let step =
                                match pattern::<IUIAutomationTextPattern>(&element, UIA_TextPatternId)
                                {
                                    Some(pattern) => f(&pattern, &seen),
                                    None => Step::Unreadable,
                                };
                            if matches!(step, Step::Different) {
                                // 只记控件的类名,不记里面的字。
                                let class: String = class.chars().take(80).collect();
                                crate::log_info!("[alternatives] 对不上时焦点在「{}」", class);
                            }
                            step
                        }
                        Some(Focus::NotABox) => Step::Unreadable,
                        Some(Focus::Secret) | None => Step::Different,
                    }
                });
                let _ = tx.send(step);
            });
        if spawned.is_err() {
            return Step::Different;
        }
        rx.recv_timeout(LIMIT).unwrap_or_else(|_| {
            gave_up.store(true, Ordering::SeqCst);
            Step::Different
        })
    }

    unsafe fn focus_is_chromium(automation: &IUIAutomation) -> bool {
        automation
            .GetFocusedElement()
            .and_then(|element| element.CurrentFrameworkId())
            .is_ok_and(|id| id.to_string() == "Chrome")
    }

    /// 反复看,直到 `look` 看到了,或者等够了 [`PATIENCE`]。
    fn wait_for<T>(mut look: impl FnMut() -> Option<T>) -> Option<T> {
        let started = Instant::now();
        loop {
            if let Some(found) = look() {
                return Some(found);
            }
            if started.elapsed() >= PATIENCE {
                return None;
            }
            std::thread::sleep(LOOK_EVERY);
        }
    }

    unsafe fn text_of(range: &IUIAutomationTextRange) -> Option<String> {
        Some(plain(&range.GetText(-1).ok()?.to_string()))
    }

    unsafe fn selection(pattern: &IUIAutomationTextPattern) -> Option<IUIAutomationTextRange> {
        let ranges = pattern.GetSelection().ok()?;
        if ranges.Length().ok()? < 1 {
            return None;
        }
        ranges.GetElement(0).ok()
    }

    /// 光标处的空范围;有选中的文字时 None。
    unsafe fn caret(pattern: &IUIAutomationTextPattern) -> Option<IUIAutomationTextRange> {
        let range = selection(pattern)?;
        let empty = range
            .CompareEndpoints(
                TextPatternRangeEndpoint_Start,
                &range,
                TextPatternRangeEndpoint_End,
            )
            .ok()?
            == 0;
        empty.then_some(range)
    }

    /// 紧挨着 `at` 开头、写着 `want` 的那一段。每个应用数「一个字」的办法不一样(表情、换行),
    /// 所以取出来比,长短不对就按差的数再取。那里写的不是 `want` 时 None。
    unsafe fn ending_at(at: &IUIAutomationTextRange, want: &str) -> Option<IUIAutomationTextRange> {
        stretch(want, |count| {
            let range = at.Clone().ok()?;
            range
                .MoveEndpointByRange(
                    TextPatternRangeEndpoint_End,
                    at,
                    TextPatternRangeEndpoint_Start,
                )
                .ok()?;
            range
                .MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, -count)
                .ok()?;
            Some(range)
        })
    }

    /// 从 `from` 的 `edge` 那一头往后、写着 `want` 的那一段。
    unsafe fn starting_at(
        from: &IUIAutomationTextRange,
        edge: windows::Win32::UI::Accessibility::TextPatternRangeEndpoint,
        want: &str,
    ) -> Option<IUIAutomationTextRange> {
        stretch(want, |count| {
            let range = from.Clone().ok()?;
            range
                .MoveEndpointByRange(TextPatternRangeEndpoint_Start, from, edge)
                .ok()?;
            range
                .MoveEndpointByRange(TextPatternRangeEndpoint_End, from, edge)
                .ok()?;
            range
                .MoveEndpointByUnit(TextPatternRangeEndpoint_End, TextUnit_Character, count)
                .ok()?;
            Some(range)
        })
    }

    unsafe fn stretch(
        want: &str,
        take: impl Fn(i32) -> Option<IUIAutomationTextRange>,
    ) -> Option<IUIAutomationTextRange> {
        let length = want.chars().count() as i32;
        let mut count = length;
        for _ in 0..4 {
            let range = take(count)?;
            let got = text_of(&range)?;
            if got == want {
                return Some(range);
            }
            let missing = length - got.chars().count() as i32;
            if missing == 0 || count + missing <= 0 {
                return None;
            }
            count += missing;
        }
        None
    }

    /// 光标前正好是 `spot` 那句的末尾时,返回那个词,和从词到光标的整段。
    unsafe fn find(
        pattern: &IUIAutomationTextPattern,
        spot: &Spot,
    ) -> Option<(IUIAutomationTextRange, IUIAutomationTextRange)> {
        let caret = caret(pattern)?;
        ending_at(&caret, &plain(&format!("{}{}{}", spot.before, spot.word, spot.after)))?;
        let rest = ending_at(&caret, &plain(&format!("{}{}", spot.word, spot.after)))?;
        let word = starting_at(&rest, TextPatternRangeEndpoint_Start, &plain(&spot.word))?;
        Some((word, rest))
    }

    unsafe fn rects_of(range: &IUIAutomationTextRange) -> Vec<Rect> {
        let Ok(array) = range.GetBoundingRectangles() else {
            return Vec::new();
        };
        if array.is_null() {
            return Vec::new();
        }
        // 一维的 double 数组,每四个是一行:左、上、宽、高。
        let count = (*array).rgsabound[0].cElements as usize;
        let data = (*array).pvData as *const f64;
        let rects = if data.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(data, count)
                .chunks_exact(4)
                .map(|r| Rect {
                    left: r[0] as i32,
                    top: r[1] as i32,
                    right: (r[0] + r[2]) as i32,
                    bottom: (r[1] + r[3]) as i32,
                })
                .collect()
        };
        let _ = SafeArrayDestroy(array);
        rects
    }

    /// 候选条挨着哪儿放:那个词(折了行就是它的头一行)。词滚到框外面看不见了,就用光标那一行。
    /// 应用不说位置时 `Some(None)`。
    unsafe fn where_is(pattern: &IUIAutomationTextPattern, spot: &Spot) -> Option<Option<Rect>> {
        let (word, rest) = find(pattern, spot)?;
        let first = rects_of(&word).first().copied();
        Some(first.or_else(|| rects_of(&rest).last().copied()))
    }

    /// 核对刚打进去的那句还在光标前,并量出那个词在屏幕上的位置。
    pub fn measure(spot: &Spot) -> Step<Option<Rect>> {
        let spot = spot.clone();
        run(move |pattern, _| {
            match wait_for(|| unsafe { where_is(pattern, &spot) }) {
                Some(place) => Step::Done(place),
                None => Step::Different,
            }
        })
    }

    unsafe fn select_in(
        pattern: &IUIAutomationTextPattern,
        spot: &Spot,
        gave_up: &AtomicBool,
    ) -> Step<()> {
        let Some((word, rest)) = find(pattern, spot) else {
            return Step::Different;
        };
        if gave_up.load(Ordering::SeqCst) || word.Select().is_err() {
            return Step::Different;
        }
        let want = plain(&spot.word);
        // 真选中了那个词才算数:接着就要往上面贴字了。
        let selected = wait_for(|| {
            let now = selection(pattern)?;
            (text_of(&now)? == want).then_some(())
        });
        if selected.is_some() {
            return Step::Done(());
        }
        // 没选上:光标放回句尾。
        let _ = rest.MoveEndpointByRange(
            TextPatternRangeEndpoint_Start,
            &rest,
            TextPatternRangeEndpoint_End,
        );
        let _ = rest.Select();
        Step::Different
    }

    /// 核对之后选中那个词。
    pub fn select(spot: &Spot) -> Step<()> {
        let spot = spot.clone();
        run(move |pattern, gave_up| unsafe { select_in(pattern, &spot, gave_up) })
    }

    /// 从选区末尾往后越过 `after`,把光标放到那儿。那里写的不是 `after` 时不动,返回 false。
    unsafe fn skip_over(pattern: &IUIAutomationTextPattern, after: &str) -> bool {
        let Some(from) = selection(pattern) else {
            return false;
        };
        let Some(range) = starting_at(&from, TextPatternRangeEndpoint_End, &plain(after)) else {
            return false;
        };
        range
            .MoveEndpointByRange(
                TextPatternRangeEndpoint_Start,
                &range,
                TextPatternRangeEndpoint_End,
            )
            .is_ok()
            && range.Select().is_ok()
    }

    unsafe fn settle_in(pattern: &IUIAutomationTextPattern, spot: &Spot) -> Step<bool> {
        let written = plain(&format!("{}{}", spot.before, spot.word));
        if wait_for(|| ending_at(&caret(pattern)?, &written)).is_none() {
            return Step::Different;
        }
        if spot.after.is_empty() {
            return Step::Done(true);
        }
        let whole = plain(&format!("{}{}{}", spot.before, spot.word, spot.after));
        let moved = skip_over(pattern, &spot.after)
            && wait_for(|| ending_at(&caret(pattern)?, &whole)).is_some();
        Step::Done(moved)
    }

    /// 贴完之后:等到新写的词(`spot.word` 是换上去的那个)真的出现在光标前,再把光标放回句尾。
    /// `Done(false)`:换上了,光标没回去。`Different`:没看到新词。
    pub fn settle(spot: &Spot) -> Step<bool> {
        let spot = spot.clone();
        run(move |pattern, _| unsafe { settle_in(pattern, &spot) })
    }

    /// 选中了却没贴成:取消选中,光标放回句尾,不能让用户接着打的字把那个词盖掉。
    pub fn deselect(spot: &Spot) -> bool {
        let spot = spot.clone();
        run(move |pattern, _| unsafe {
            Step::Done(skip_over(pattern, &spot.after))
        }) == Step::Done(true)
    }

    // ── 按键 ──

    const SHIFT: u16 = 0x10;
    const LEFT: u16 = 0x25;
    const RIGHT: u16 = 0x27;

    /// (哪个键, 按下还是松开)。方向键要带「扩展键」标志:不带的话 NumLock 开着时系统当成小键盘的
    /// 4 和 6,Shift 会被临时松开,就选不中了。
    fn send(events: &[(u16, bool)]) {
        #[repr(C)]
        struct KeyInput {
            vk: u16,
            scan: u16,
            flags: u32,
            time: u32,
            extra: usize,
        }
        /// `INPUT`:联合体按最大的 `MOUSEINPUT` 算,比 `KEYBDINPUT` 多 8 字节。
        #[repr(C)]
        struct Input {
            kind: u32,
            key: KeyInput,
            rest: [u32; 2],
        }
        #[link(name = "user32")]
        extern "system" {
            fn SendInput(count: u32, inputs: *const Input, size: i32) -> u32;
            fn MapVirtualKeyW(code: u32, kind: u32) -> u32;
        }
        const KEYBOARD: u32 = 1;
        const EXTENDED: u32 = 1;
        const UP: u32 = 2;
        let inputs: Vec<Input> = events
            .iter()
            .map(|&(vk, down)| Input {
                kind: KEYBOARD,
                key: KeyInput {
                    vk,
                    scan: unsafe { MapVirtualKeyW(vk as u32, 0) } as u16,
                    flags: (if vk == SHIFT { 0 } else { EXTENDED }) | (if down { 0 } else { UP }),
                    time: 0,
                    extra: 0,
                },
                rest: [0; 2],
            })
            .collect();
        unsafe {
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<Input>() as i32,
            );
        }
    }

    fn taps(vk: u16, times: usize) -> impl Iterator<Item = (u16, bool)> {
        std::iter::repeat([(vk, true), (vk, false)]).take(times).flatten()
    }

    /// 光标在句尾:← 走到词尾,Shift+← 选中它。
    pub fn select_by_keys(spot: &Spot) {
        let mut events: Vec<(u16, bool)> = taps(LEFT, spot.after.chars().count()).collect();
        events.push((SHIFT, true));
        events.extend(taps(LEFT, spot.word.chars().count()));
        events.push((SHIFT, false));
        send(&events);
    }

    /// → 按 `times` 下,回到句尾。
    pub fn keys_right(times: usize) {
        send(&taps(RIGHT, times).collect::<Vec<_>>());
    }

    // ── 窗口 ──

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Area {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetForegroundWindow() -> *mut c_void;
        fn SetForegroundWindow(hwnd: *mut c_void) -> i32;
        fn GetWindowThreadProcessId(hwnd: *mut c_void, process_id: *mut u32) -> u32;
        fn GetWindowRect(hwnd: *mut c_void, rect: *mut Area) -> i32;
        fn GetGUIThreadInfo(thread: u32, info: *mut GuiThreadInfo) -> i32;
        fn MapWindowPoints(
            from: *mut c_void,
            to: *mut c_void,
            points: *mut Area,
            count: u32,
        ) -> i32;
    }

    #[repr(C)]
    struct GuiThreadInfo {
        size: u32,
        flags: u32,
        active: *mut c_void,
        focus: *mut c_void,
        capture: *mut c_void,
        menu_owner: *mut c_void,
        move_size: *mut c_void,
        caret: *mut c_void,
        caret_rect: Area,
    }

    /// 前台窗口的句柄(当数字用),没有时 0。
    pub fn foreground_window() -> isize {
        unsafe { GetForegroundWindow() as isize }
    }

    /// 前台是不是本应用自己的窗口。
    pub fn own_window_in_front() -> bool {
        unsafe {
            let hwnd = GetForegroundWindow();
            let mut pid = 0u32;
            !hwnd.is_null() && {
                GetWindowThreadProcessId(hwnd, &mut pid);
                pid == std::process::id()
            }
        }
    }

    /// 把前台还给 `window`。候选条不抢焦点,正常用不着;万一点它的时候被抢了,得还回去才能贴字。
    pub fn bring_back(window: isize) {
        unsafe {
            SetForegroundWindow(window as *mut c_void);
        }
    }

    pub fn window_rect(window: isize) -> Option<Rect> {
        let mut area = Area::default();
        let ok = unsafe { GetWindowRect(window as *mut c_void, &mut area) } != 0;
        ok.then_some(Rect {
            left: area.left,
            top: area.top,
            right: area.right,
            bottom: area.bottom,
        })
    }

    fn gui_info(window: isize) -> Option<GuiThreadInfo> {
        unsafe {
            let thread = GetWindowThreadProcessId(window as *mut c_void, std::ptr::null_mut());
            let mut info: GuiThreadInfo = std::mem::zeroed();
            info.size = std::mem::size_of::<GuiThreadInfo>() as u32;
            (thread != 0 && GetGUIThreadInfo(thread, &mut info) != 0).then_some(info)
        }
    }

    /// `window` 里系统光标的位置。自己画光标的应用没有。
    fn system_caret(window: isize) -> Option<Rect> {
        let info = gui_info(window)?;
        let mut area = info.caret_rect;
        if info.caret.is_null() || area.bottom <= area.top {
            return None;
        }
        unsafe {
            MapWindowPoints(info.caret, std::ptr::null_mut(), &mut area, 2);
        }
        Some(Rect {
            left: area.left,
            top: area.top,
            right: area.right,
            bottom: area.bottom,
        })
    }

    /// 通过辅助功能接口问光标在哪。Chrome 内核的应用自己画光标,但这里说得出来,VS Code 的编辑器也是。
    unsafe fn accessible_caret(window: isize) -> Option<Rect> {
        const OBJID_CARET: u32 = 0xFFFF_FFF8;
        let mut found = std::ptr::null_mut();
        AccessibleObjectFromWindow(
            HWND(window as *mut c_void),
            OBJID_CARET,
            &IAccessible::IID,
            &mut found,
        )
        .ok()?;
        if found.is_null() {
            return None;
        }
        let caret = IAccessible::from_raw(found);
        // 0(CHILDID_SELF):光标自己。
        let mut itself = VARIANT::default();
        (*itself.Anonymous.Anonymous).vt = VT_I4;
        let (mut left, mut top, mut width, mut height) = (0, 0, 0, 0);
        caret
            .accLocation(&mut left, &mut top, &mut width, &mut height, &itself)
            .ok()?;
        (height > 0).then_some(Rect {
            left,
            top,
            right: left + width.max(1),
            bottom: top + height,
        })
    }

    /// `window` 里的光标在屏幕上哪儿。要等那个应用回话,别在主线程上调;最多等 150 ms。
    pub fn caret_on_screen(window: isize) -> Option<Rect> {
        const ANSWER_LIMIT: Duration = Duration::from_millis(150);
        if let Some(caret) = system_caret(window) {
            return Some(caret);
        }
        let focus = gui_info(window)?.focus as isize;
        let asked = if focus == 0 { window } else { focus };
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("caret-place".into())
            .spawn(move || {
                let _ = tx.send(with_com(|| unsafe { accessible_caret(asked) }));
            })
            .ok()?;
        rx.recv_timeout(ANSWER_LIMIT).ok().flatten()
    }

    fn cursor() -> Option<(i32, i32)> {
        #[repr(C)]
        struct Point {
            x: i32,
            y: i32,
        }
        #[link(name = "user32")]
        extern "system" {
            fn GetCursorPos(point: *mut Point) -> i32;
        }
        let mut at = Point { x: 0, y: 0 };
        (unsafe { GetCursorPos(&mut at) } != 0).then_some((at.x, at.y))
    }

    /// 应用不说那个词在哪:估一个地方放候选条,和是怎么估的(写日志)。`before` 是贴之前光标在哪,
    /// 贴进去的是 `lead` 接着 `rest`,`rest` 从那个词开始。会等字出来,别在主线程上调。
    pub fn guess_place(
        window: isize,
        before: Option<Rect>,
        lead: &str,
        rest: &str,
    ) -> (Option<Rect>, &'static str) {
        let started = Instant::now();
        let caret = loop {
            let now = caret_on_screen(window);
            // 还在原来的地方:字还没出来。
            if now.is_none() || now != before || started.elapsed() >= PATIENCE {
                break now;
            }
            std::thread::sleep(LOOK_EVERY);
        };
        if let Some(caret) = caret {
            return (Some(between_carets(before, caret, lead, rest)), "按光标估的位置");
        }
        match window_rect(window) {
            Some(window) => (Some(near_the_box(window, cursor())), "问不出光标在哪,放在输入框附近"),
            None => (None, "放在屏幕底下"),
        }
    }

    /// 测试是并行跑的:开真窗口的、问前台是谁的,一次只跑一个。
    #[cfg(test)]
    pub fn on_screen() -> std::sync::MutexGuard<'static, ()> {
        static SCREEN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        SCREEN.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 对着真的编辑框跑一遍:找到、选中、换掉、光标回句尾。Windows CI 上跑。
    #[cfg(test)]
    mod tests {
        use super::*;

        #[repr(C)]
        struct Message {
            hwnd: *mut c_void,
            message: u32,
            wparam: usize,
            lparam: isize,
            time: u32,
            x: i32,
            y: i32,
            private: u32,
        }

        #[link(name = "user32")]
        extern "system" {
            fn CreateWindowExW(
                ex_style: u32,
                class: *const u16,
                title: *const u16,
                style: u32,
                x: i32,
                y: i32,
                width: i32,
                height: i32,
                parent: *mut c_void,
                menu: *mut c_void,
                instance: *mut c_void,
                param: *mut c_void,
            ) -> *mut c_void;
            fn DestroyWindow(hwnd: *mut c_void) -> i32;
            fn SendMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
            fn PeekMessageW(msg: *mut Message, hwnd: *mut c_void, min: u32, max: u32, remove: u32)
                -> i32;
            fn TranslateMessage(msg: *const Message) -> i32;
            fn DispatchMessageW(msg: *const Message) -> isize;
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn LoadLibraryW(name: *const u16) -> *mut c_void;
        }

        fn wide(s: &str) -> Vec<u16> {
            s.encode_utf16().chain(Some(0)).collect()
        }

        const EM_SETSEL: u32 = 0x00B1;
        const EM_REPLACESEL: u32 = 0x00C2;

        /// 开一个编辑框,写上 `text`,光标放在末尾,在另一个线程里对它跑 `f`(窗口的消息由这个
        /// 线程处理)。
        fn with_box<T: Send + 'static>(
            class: &str,
            text: &str,
            f: impl FnOnce(&IUIAutomationTextPattern, isize) -> T + Send + 'static,
        ) -> T {
            const VISIBLE_POPUP_MULTILINE: u32 = 0x9000_0000 | 0x0004;
            let _alone = on_screen();
            unsafe {
                LoadLibraryW(wide("Msftedit.dll").as_ptr());
                let hwnd = CreateWindowExW(
                    0,
                    wide(class).as_ptr(),
                    wide(text).as_ptr(),
                    VISIBLE_POPUP_MULTILINE,
                    50,
                    50,
                    600,
                    200,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                assert!(!hwnd.is_null(), "建不出 {class}");
                let end = text.encode_utf16().count();
                SendMessageW(hwnd, EM_SETSEL, end, end as isize);
                let handle = hwnd as isize;
                let worker = std::thread::spawn(move || {
                    with_com(|| {
                        let automation = connect().expect("UI Automation");
                        let element = automation
                            .ElementFromHandle(HWND(handle as *mut c_void))
                            .expect("编辑框的元素");
                        let pattern =
                            pattern::<IUIAutomationTextPattern>(&element, UIA_TextPatternId)
                                .expect("编辑框的 TextPattern");
                        f(&pattern, handle)
                    })
                });
                while !worker.is_finished() {
                    let mut msg: Message = std::mem::zeroed();
                    while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, 1) != 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                DestroyWindow(hwnd);
                worker.join().unwrap()
            }
        }

        fn type_over(hwnd: isize, text: &str) {
            let text = wide(text);
            unsafe {
                SendMessageW(
                    hwnd as *mut c_void,
                    EM_REPLACESEL,
                    1,
                    text.as_ptr() as isize,
                );
            }
        }

        fn spot(before: &str, word: &str, after: &str) -> Spot {
            Spot {
                before: before.into(),
                word: word.into(),
                after: after.into(),
            }
        }

        const RICH: &str = "RICHEDIT50W";

        #[test]
        fn replaces_the_word_and_puts_the_caret_back() {
            let seen = with_box(RICH, "上一句。把任务指派给王瑞,今天要。", |p, hwnd| unsafe {
                let at = spot("把任务指派给王", "瑞", ",今天要。");
                let place = where_is(p, &at);
                let selected = select_in(p, &at, &AtomicBool::new(false));
                type_over(hwnd, "睿智");
                let new = at.with_word("睿智");
                let settled = settle_in(p, &new);
                // 光标回到了句尾,而且能接着换回来
                let again = select_in(p, &new, &AtomicBool::new(false));
                type_over(hwnd, "瑞");
                (place, selected, settled, again, settle_in(p, &at), find(p, &at).is_some())
            });
            let (place, selected, settled, again, back, found) = seen;
            let rect = place.expect("找到那个词").expect("知道它在哪");
            assert!(rect.right > rect.left && rect.bottom > rect.top, "{rect:?}");
            assert_eq!(selected, Step::Done(()));
            assert_eq!(settled, Step::Done(true));
            assert_eq!(again, Step::Done(()));
            assert_eq!(back, Step::Done(true));
            assert!(found);
        }

        /// 一句话折成好几行:候选条挨着那个词,不是挨着句尾(在浏览器里说了三百多字,离得老远)。
        #[test]
        fn a_long_sentence_still_points_at_the_word() {
            let tail = format!(",{}。", "后面还有很长的一段话".repeat(12));
            let text = format!("把任务指派给王瑞{tail}");
            let (place, word, lines) = with_box(RICH, &text, move |p, _| unsafe {
                let at = spot("把任务指派给王", "瑞", &tail);
                let (word, rest) = find(p, &at).expect("找到那个词");
                (where_is(p, &at), rects_of(&word), rects_of(&rest).len())
            });
            assert!(lines > 1, "要折行才测得到");
            assert_eq!(place, Some(word.first().copied()));
        }

        /// 表情、换行:每个应用数「一个字」的办法不一样,照样要找得准。
        #[test]
        fn emoji_and_line_breaks_do_not_shift_the_word() {
            let ok = with_box(RICH, "好的👍找王瑞\r\n再说👍吧", |p, _| unsafe {
                find(p, &spot("好的👍找", "王瑞", "\n再说👍吧"))
                    .and_then(|(word, _)| text_of(&word))
            });
            assert_eq!(ok.as_deref(), Some("王瑞"));
        }

        /// 光标前面已经不是那一句了:什么都不能动。
        #[test]
        fn leaves_the_box_alone_when_the_sentence_changed() {
            let steps = with_box(RICH, "把任务指派给王瑞。好的", |p, _| unsafe {
                let gone = AtomicBool::new(false);
                (
                    select_in(p, &spot("把任务指派给王", "瑞", "。"), &gone),
                    select_in(p, &spot("把任务指派给李", "瑞", "。好的"), &gone),
                    settle_in(p, &spot("指派给王", "睿", "。好的")),
                    // 已经不等它了:找得到也不许动手
                    select_in(p, &spot("把任务指派给王", "瑞", "。好的"), &AtomicBool::new(true)),
                    caret(p).is_some(),
                )
            });
            assert_eq!(
                steps,
                (Step::Different, Step::Different, Step::Different, Step::Different, true)
            );
        }

        /// 没有输入框拿着焦点的地方也不能出事、不能卡住。
        #[test]
        fn asking_without_a_box_in_focus_is_harmless() {
            let _alone = on_screen();
            let started = Instant::now();
            assert!(!matches!(measure(&spot("", "瑞", "。")), Step::Done(_)));
            assert!(started.elapsed() < LIMIT + Duration::from_millis(500));
            let _ = (foreground_window(), own_window_in_front(), caret_on_screen(0));
            assert!(window_rect(0).is_none());
        }

        /// 问光标在哪的两条路都走一遍:编辑框拿着焦点时有系统光标;没有这个窗口时老实说不知道。
        #[test]
        fn the_caret_can_be_found_on_screen() {
            let (at, area) = with_box(RICH, "把任务指派给王瑞。", |_, hwnd| {
                (caret_on_screen(hwnd), window_rect(hwnd))
            });
            // CI 上窗口不一定拿得到焦点,拿不到就没有光标;有的话一定在窗口里。
            if let (Some(at), Some(area)) = (at, area) {
                assert!(area.contains(at.left, at.top), "{at:?} 不在 {area:?} 里");
            }
            assert_eq!(caret_on_screen(0), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alt(start: usize, end: usize) -> Alternative {
        Alternative {
            start,
            end,
            text: String::new(),
            options: vec!["睿".into()],
            source: String::new(),
        }
    }

    #[test]
    fn a_code_editor_is_not_a_terminal() {
        assert!(is_code_editor("native-edit-context"));
        assert!(is_code_editor("inputarea monaco-mouse-cursor-text"));
        // 在 VS Code 上看到的:终端、搜索框;还有普通网页的输入框
        for class in ["xterm-helper-textarea", "input empty", "tiptap ProseMirror", ""] {
            assert!(!is_code_editor(class), "{class}");
        }
    }

    #[test]
    fn the_word_is_guessed_between_two_carets() {
        let caret = |left: i32, top: i32| Rect { left, top, right: left + 1, bottom: top + 25 };
        // 「指派给王瑞。」:六个字走了 120,「瑞」前面有四个
        let at = between_carets(Some(caret(100, 77)), caret(220, 77), "指派给王", "瑞。");
        assert_eq!((at.left, at.top, at.bottom), (180, 77, 102));
        // 字母只有汉字一半宽
        let at = between_carets(Some(caret(100, 77)), caret(200, 77), "ab", "瑞瑞瑞瑞");
        assert_eq!(at.left, 120);
        // 折了行、不知道原来在哪、什么都没打:用光标现在的位置
        for from in [Some(caret(100, 52)), None, Some(caret(300, 77))] {
            assert_eq!(between_carets(from, caret(220, 77), "指派给王", "瑞。"), caret(220, 77));
        }
        assert_eq!(between_carets(Some(caret(1, 77)), caret(220, 77), "", ""), caret(220, 77));
    }

    #[test]
    fn without_a_caret_it_goes_near_the_box_at_the_bottom_of_the_window() {
        let window = Rect { left: 832, top: 336, right: 1728, bottom: 1112 };
        // 刚点过输入框:鼠标旁边,让开指针
        let at = near_the_box(window, Some((1300, 1000)));
        assert_eq!((at.left, at.bottom), (1300, 1020));
        // 鼠标在聊天记录上、在窗口外面、问不出来:贴着窗口下边
        for mouse in [Some((1300, 500)), Some((1096, 1186)), None] {
            assert_eq!(near_the_box(window, mouse).bottom, 1112);
            assert_eq!(near_the_box(window, mouse).left, 1280);
        }
    }

    #[test]
    fn a_spot_is_cut_by_characters() {
        let spot = Spot::of("👍把任务指派给王瑞。", &alt(8, 9));
        assert_eq!(spot.before, "👍把任务指派给王".chars().take(8).collect::<String>());
        assert_eq!(spot.word, "瑞");
        assert_eq!(spot.after, "。");
        // 前面只带几个字,够核对就行
        let long = "字".repeat(50) + "瑞";
        let spot = Spot::of(&long, &alt(50, 51));
        assert_eq!(spot.before.chars().count(), LEAD_CHARS);
        assert_eq!((spot.word.as_str(), spot.after.as_str()), ("瑞", ""));
        assert_eq!(spot.with_word("睿").word, "睿");
    }

    #[test]
    fn keys_are_used_only_where_one_press_is_one_character() {
        let spot = |word: &str, after: &str| Spot {
            before: "给王".into(),
            word: word.into(),
            after: after.into(),
        };
        assert!(keys_can_reach("Weixin.exe", &spot("瑞", "。")));
        assert!(!keys_can_reach("WindowsTerminal.exe", &spot("瑞", "。")));
        assert!(!keys_can_reach("cmd.exe", &spot("瑞", "。")));
        assert!(!keys_can_reach("Weixin.exe", &spot("瑞", "👍")));
        assert!(!keys_can_reach("Weixin.exe", &spot("瑞", "。\n好")));
        assert!(!keys_can_reach("Weixin.exe", &spot("瑞", &"字".repeat(61))));
    }

    #[test]
    fn text_is_compared_without_layout_differences() {
        assert_eq!(plain("一\r\n二\r三\u{A0}四\u{FFFC}"), "一\n二\n三 四");
    }

    #[test]
    fn a_rect_contains_its_top_left_but_not_its_bottom_right() {
        let r = Rect { left: 10, top: 20, right: 30, bottom: 40 };
        assert!(r.contains(10, 20) && r.contains(29, 39));
        assert!(!r.contains(30, 39) && !r.contains(9, 20));
    }
}
