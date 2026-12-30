//! 读光标前后已经写着的文字(上下文感知的第 2 步,设计见 docs/context-and-alternatives.md)。
//!
//! - **Windows**:UI Automation。焦点控件有 TextPattern 的,从选区(没选中时就是光标)往前取
//!   [`BEFORE_CHARS`] 个字、往后取 [`AFTER_CHARS`] 个字;只有 ValuePattern 的(一些单行输入框)
//!   取整个框的值,当光标在末尾。Chrome 内核的应用(Chrome、Edge、Electron)里,输入框的文字范围
//!   能一直移到框外的页面上:光标前后的文字收在框里,框前面那一段页面文字(聊天窗口里就是上面的
//!   对话)另外放在 [`CaretText::nearby`],见 `around_selection` 和 `page_before`。
//! - **macOS**:辅助功能接口(模拟打字本来就要这个权限):`AXSelectedTextRange` 拿光标位置,
//!   `AXStringForRange` 按范围取字;取不到的退到 `AXValue` 自己切。
//! - **Linux**:AT-SPI2(走 D-Bus)。后台跟踪焦点事件记下有焦点的对象,读的时候用 Text 接口的
//!   `CaretOffset` 和 `GetText` 取,见 atspi.rs。X11、Wayland 都能用;Chrome、Electron 要打开
//!   系统的辅助功能支持才有文字。
//!
//! 每次读都在单独的线程里,限时 [`READ_TIMEOUT`],超时就当没读到:UI Automation 碰上卡死的
//! 应用会挂住,不能让它拖住录音。不碰剪贴板、不模拟按键。密码框不读,只读输入框和文档。
//! 读不到(微信这类自己画界面的应用)时,上下文退回「最近输进这个窗口的几句」(context.rs)。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// 这个平台读不读得了(读不了的不用为它开线程、记日志)。
pub const SUPPORTED: bool = cfg!(any(target_os = "windows", target_os = "macos", target_os = "linux"));

/// 打开了「读光标前后的文字」:先做好读的准备。Linux 上起后台线程跟踪输入焦点(AT-SPI 问不出
/// 「现在焦点在哪」,要从事件里记,起得越早越好);别的平台什么都不用做。
pub fn prepare() {
    #[cfg(target_os = "linux")]
    crate::atspi::start_watching();
}

/// 读一次最多等多久。
pub const READ_TIMEOUT: Duration = Duration::from_millis(150);
/// 光标前取多少字(服务端识别只用末尾 60 字,整理用末尾 200 字)。
pub const BEFORE_CHARS: usize = 300;
/// 光标后取多少字。
pub const AFTER_CHARS: usize = 100;
/// 输入框外面、页面上在它前面的文字取多少字。里面夹着按钮名、时间、空行,服务端去掉这些之后
/// 最多用 300 字,所以多取一些。实测取 1000 字 12–16 毫秒。
pub const NEARBY_CHARS: usize = 1000;

/// 读到的光标前后的文字。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaretText {
    /// 光标(选区开头)前的文字,末尾就是光标处。
    pub before: String,
    /// 光标(选区末尾)后的文字,开头就是光标处。
    pub after: String,
    /// 光标位置是读到的。false:只读到了整个框的值,当光标在末尾(`after` 为空)。
    pub exact: bool,
    /// 输入框外面、页面上在它前面的文字(只有 Windows 上 Chrome 内核的应用有)。它不在光标前,
    /// 不能拿来补标点,只发给识别服务当参考。
    pub nearby: String,
    /// Windows 自己的编辑框(记事本这类):读到的一定就是框里的字,读到是空的就真是空的。
    /// 别的应用不一定,见 [`pasted`]。
    pub native_edit: bool,
}

/// 粘贴前后各读了一次,看字进去没有。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pasted {
    /// 框里的字变了。
    Yes,
    /// 一个字都没变。
    No,
    /// 没变,但这个框不一定反映内容,不能下结论。
    CantTell,
}

/// `reflects`:这个应用里以前粘贴之后读到的字变过。
///
/// 有的应用贴进去了,读到的框也不变:VS Code 的编辑器、Google 文档把字画在别处,焦点里的输入框
/// 一直是空的。对它们说「没贴进去」,用户就会再贴一遍。所以 Windows 自己的编辑框直接信;别的
/// 要框里本来就有字、又见过它变,才信。
pub fn pasted(before: &CaretText, after: &CaretText, reflects: bool) -> Pasted {
    if before.before != after.before || before.after != after.after {
        return Pasted::Yes;
    }
    let has_text = before
        .before
        .chars()
        .chain(before.after.chars())
        .any(char::is_alphanumeric);
    if (before.native_edit && after.native_edit) || (reflects && has_text) {
        Pasted::No
    } else {
        Pasted::CantTell
    }
}

/// [`pasted`] 说没进去时,能不能自动再贴一次。要求比弹提示严:弹错了用户自己会看一眼框里,
/// 自动贴错了就是一句话贴两遍。所以只信 Windows 自己的编辑框,而且光标位置要是读到的 —— 只读到
/// 整个框的值时,长文只留末尾一段,字贴在中间就看不出来。
pub fn safe_to_repeat(before: &CaretText, after: &CaretText) -> bool {
    [before, after].iter().all(|t| t.native_edit && t.exact)
}

/// 还没回来的读取线程数。碰上卡死的应用时线程会挂一阵(系统自己的超时才放它回来),
/// 挂着的够多了就先不读,免得一直开新线程。
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);
const MAX_IN_FLIGHT: usize = 2;

/// 读焦点输入框里光标前后的文字。会阻塞最多 [`READ_TIMEOUT`],别在主线程上调。
/// 读不到、超时、密码框、平台不支持时 None。
///
/// `excluded` 是「不读文字的应用」名单。调用方已经按前台应用名核对过;Linux 的 Wayland 会话认不出
/// 前台应用,所以 Linux 上按焦点输入框所在的进程再核对一次(atspi.rs)。
pub fn read(excluded: Vec<String>) -> Option<CaretText> {
    if IN_FLIGHT.fetch_add(1, Ordering::SeqCst) >= MAX_IN_FLIGHT {
        IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
        return None;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("caret-reader".into())
        .spawn(move || {
            #[cfg(target_os = "linux")]
            let result = imp::read_blocking(&excluded).map(tidy);
            #[cfg(not(target_os = "linux"))]
            let result = {
                let _ = &excluded;
                imp::read_blocking().map(tidy)
            };
            IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
            let _ = tx.send(result);
        });
    if spawned.is_err() {
        IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
        return None;
    }
    rx.recv_timeout(READ_TIMEOUT).ok().flatten()
}

/// 换行统一成 `\n`(Word 一类给的是 `\r`),去掉占位符 U+FFFC(浏览器经 AT-SPI 给的文字里,
/// 链接、图片这些嵌在文字中的对象各占一个),前文只留末尾、后文只留开头。
fn tidy(text: CaretText) -> CaretText {
    let norm = |s: &str| {
        s.replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\u{FFFC}', "")
    };
    let before = norm(&text.before);
    let count = before.chars().count();
    CaretText {
        before: before.chars().skip(count.saturating_sub(BEFORE_CHARS)).collect(),
        after: norm(&text.after).chars().take(AFTER_CHARS).collect(),
        exact: text.exact,
        nearby: norm(&text.nearby),
        native_edit: text.native_edit,
    }
}

#[cfg(target_os = "windows")]
pub(crate) use imp::{connect, pattern, typing_box, with_com, Focus};

#[cfg(target_os = "windows")]
mod imp {
    use super::{CaretText, AFTER_CHARS, BEFORE_CHARS, NEARBY_CHARS, READ_TIMEOUT};
    use std::time::Instant;
    use windows::core::Interface;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomation2, IUIAutomationElement,
        IUIAutomationTextPattern, IUIAutomationTextRange, IUIAutomationValuePattern,
        TextPatternRangeEndpoint_End, TextPatternRangeEndpoint_Start, TextUnit_Character,
        UIA_ComboBoxControlTypeId, UIA_DocumentControlTypeId, UIA_EditControlTypeId,
        UIA_TextPatternId, UIA_ValuePatternId, UIA_PATTERN_ID,
    };

    pub fn read_blocking() -> Option<CaretText> {
        with_com(|| unsafe { read_focused() })
    }

    /// 每次一个新线程:进多线程套间(UI Automation 推荐的),用完再退出。
    pub(crate) fn with_com<T>(f: impl FnOnce() -> T) -> T {
        unsafe {
            let inited = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let result = f();
            if inited {
                CoUninitialize();
            }
            result
        }
    }

    pub(crate) unsafe fn connect() -> Option<IUIAutomation> {
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        // 碰上卡住的应用,让系统那一侧也早点放弃(外面另有 150 ms 的总限时)。
        if let Ok(automation2) = automation.cast::<IUIAutomation2>() {
            let _ = automation2.SetConnectionTimeout(300);
            let _ = automation2.SetTransactionTimeout(300);
        }
        Some(automation)
    }

    /// 键盘焦点在什么上。
    pub(crate) enum Focus {
        /// 能打字的输入框或文档;有 ValuePattern 的带上。
        Box(IUIAutomationElement, Option<IUIAutomationValuePattern>),
        /// 不是输入框,或者只读:应用自己画的界面(微信)也是这样。
        NotABox,
        /// 密码框(问不出来也当它是)。
        Secret,
    }

    pub(crate) unsafe fn typing_box(automation: &IUIAutomation) -> Option<Focus> {
        let element = automation.GetFocusedElement().ok()?;
        // 只读输入框和文档:焦点在按钮、列表上时打字本来也进不去。
        let control_type = element.CurrentControlType().ok()?;
        if control_type != UIA_EditControlTypeId
            && control_type != UIA_DocumentControlTypeId
            && control_type != UIA_ComboBoxControlTypeId
        {
            return Some(Focus::NotABox);
        }
        // 密码框不读;问不出来也当它是。
        if element
            .CurrentIsPassword()
            .map(|b| b.as_bool())
            .unwrap_or(true)
        {
            return Some(Focus::Secret);
        }
        let value = pattern::<IUIAutomationValuePattern>(&element, UIA_ValuePatternId);
        // 只读的(网页正文、日志窗口)不算输入的地方。
        if let Some(value) = &value {
            if value.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(false) {
                return Some(Focus::NotABox);
            }
        }
        Some(Focus::Box(element, value))
    }

    unsafe fn read_focused() -> Option<CaretText> {
        let started = Instant::now();
        let automation = connect()?;
        let Focus::Box(element, value) = typing_box(&automation)? else {
            return None;
        };
        let chromium = element
            .CurrentFrameworkId()
            .map(|id| id.to_string() == "Chrome")
            .unwrap_or(false);
        // 新旧记事本、写字板、对话框里的输入框:`RichEditD2DPT`、`RICHEDIT50W`、`Edit`。
        let native_edit = element
            .CurrentClassName()
            .map(|class| {
                let class = class.to_string().to_lowercase();
                class == "edit" || class.starts_with("richedit")
            })
            .unwrap_or(false);
        // Chrome 内核的空输入框:文字范围里给的是标签或占位提示的字,不是框里的。只对它这样判断:
        // 别的控件可能不填值、只从 TextPattern 给文字。
        let empty_box = chromium
            && value
                .as_ref()
                .and_then(|v| v.CurrentValue().ok())
                .is_some_and(|v| v.to_string().is_empty());
        let text_pattern = pattern::<IUIAutomationTextPattern>(&element, UIA_TextPatternId);
        let in_box = if empty_box {
            Some(CaretText {
                exact: true,
                ..Default::default()
            })
        } else {
            text_pattern.as_ref().and_then(|p| around_selection(p))
        };
        if let Some(mut text) = in_box {
            text.native_edit = native_edit;
            // 页面上的文字只是锦上添花:前面已经用掉一半时间的(页面很大、机器很忙)就不读了,
            // 不能因为它超时,连框里读到的也丢了。
            if chromium && started.elapsed() < READ_TIMEOUT / 2 {
                text.nearby = text_pattern
                    .as_ref()
                    .and_then(|p| page_before(p))
                    .unwrap_or_default();
            }
            return Some(text);
        }
        let all = value?.CurrentValue().ok()?.to_string();
        Some(CaretText {
            before: all,
            native_edit,
            ..Default::default()
        })
    }

    pub(crate) unsafe fn pattern<T: Interface>(
        element: &IUIAutomationElement,
        id: UIA_PATTERN_ID,
    ) -> Option<T> {
        element
            .GetCurrentPattern(id)
            .ok()?
            .cast::<T>()
            .ok()
    }

    /// 输入框前面那一段页面文字(只对 Chrome 内核的应用用):从框的开头往前移,能移到页面上去。
    unsafe fn page_before(pattern: &IUIAutomationTextPattern) -> Option<String> {
        let control: IUIAutomationTextRange = pattern.DocumentRange().ok()?;
        let page = control.Clone().ok()?;
        // 先收成框开头处的空范围,再把开头往前移。
        page.MoveEndpointByRange(
            TextPatternRangeEndpoint_End,
            &control,
            TextPatternRangeEndpoint_Start,
        )
        .ok()?;
        page.MoveEndpointByUnit(
            TextPatternRangeEndpoint_Start,
            TextUnit_Character,
            -(NEARBY_CHARS as i32),
        )
        .ok()?;
        Some(page.GetText(-1).ok()?.to_string())
    }

    /// 选区(没选中时是光标处的空选区)前后各取一段,不出这个控件。
    ///
    /// Chrome 内核的应用里,一个输入框的文字范围能接着移到整个页面上:在空的聊天输入框里往前取
    /// 300 字,取到的是框上面的对话 —— 拿它当光标前的文字,就会给一条新消息的开头补上句号。
    /// 所以移完要和控件自己的范围(`DocumentRange`)比,出界的收回来。
    unsafe fn around_selection(pattern: &IUIAutomationTextPattern) -> Option<CaretText> {
        let ranges = pattern.GetSelection().ok()?;
        if ranges.Length().ok()? < 1 {
            return None;
        }
        let selection: IUIAutomationTextRange = ranges.GetElement(0).ok()?;
        let control: IUIAutomationTextRange = pattern.DocumentRange().ok()?;

        let before = selection.Clone().ok()?;
        before
            .MoveEndpointByRange(
                TextPatternRangeEndpoint_End,
                &selection,
                TextPatternRangeEndpoint_Start,
            )
            .ok()?;
        before
            .MoveEndpointByUnit(
                TextPatternRangeEndpoint_Start,
                TextUnit_Character,
                -(BEFORE_CHARS as i32),
            )
            .ok()?;
        let past_start = before
            .CompareEndpoints(
                TextPatternRangeEndpoint_Start,
                &control,
                TextPatternRangeEndpoint_Start,
            )
            .ok()?
            < 0;
        if past_start {
            before
                .MoveEndpointByRange(
                    TextPatternRangeEndpoint_Start,
                    &control,
                    TextPatternRangeEndpoint_Start,
                )
                .ok()?;
        }

        let after = selection.Clone().ok()?;
        after
            .MoveEndpointByRange(
                TextPatternRangeEndpoint_Start,
                &selection,
                TextPatternRangeEndpoint_End,
            )
            .ok()?;
        after
            .MoveEndpointByUnit(
                TextPatternRangeEndpoint_End,
                TextUnit_Character,
                AFTER_CHARS as i32,
            )
            .ok()?;
        let past_end = after
            .CompareEndpoints(
                TextPatternRangeEndpoint_End,
                &control,
                TextPatternRangeEndpoint_End,
            )
            .ok()?
            > 0;
        if past_end {
            after
                .MoveEndpointByRange(
                    TextPatternRangeEndpoint_End,
                    &control,
                    TextPatternRangeEndpoint_End,
                )
                .ok()?;
        }

        Some(CaretText {
            before: before.GetText(-1).ok()?.to_string(),
            after: after.GetText(-1).ok()?.to_string(),
            exact: true,
            ..Default::default()
        })
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{CaretText, AFTER_CHARS, BEFORE_CHARS};
    use core_foundation::base::{CFGetTypeID, CFRelease, CFTypeRef, TCFType};
    use core_foundation::number::{CFNumber, CFNumberRef};
    use core_foundation::string::{CFString, CFStringRef};
    use std::ffi::c_void;

    type AXUIElementRef = CFTypeRef;
    type AXError = i32;
    const AX_SUCCESS: AXError = 0;
    /// `kAXValueCFRangeType`
    const AX_VALUE_CF_RANGE: u32 = 4;

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    struct CFRange {
        location: isize,
        length: isize,
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXUIElementCreateSystemWide() -> AXUIElementRef;
        fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, timeout: f32) -> AXError;
        fn AXUIElementCopyAttributeValue(
            element: AXUIElementRef,
            attribute: CFStringRef,
            value: *mut CFTypeRef,
        ) -> AXError;
        fn AXUIElementCopyParameterizedAttributeValue(
            element: AXUIElementRef,
            attribute: CFStringRef,
            parameter: CFTypeRef,
            result: *mut CFTypeRef,
        ) -> AXError;
        fn AXValueCreate(value_type: u32, value: *const c_void) -> CFTypeRef;
        /// 返回 Apple 的 `Boolean`(UInt8)。
        fn AXValueGetValue(value: CFTypeRef, value_type: u32, out: *mut c_void) -> u8;
    }

    /// Copy / Create 出来的 CF 对象,离开作用域时释放。
    struct Owned(CFTypeRef);

    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    fn attr(element: AXUIElementRef, name: &str) -> Option<Owned> {
        let name = CFString::new(name);
        let mut value: CFTypeRef = std::ptr::null();
        let err =
            unsafe { AXUIElementCopyAttributeValue(element, name.as_concrete_TypeRef(), &mut value) };
        (err == AX_SUCCESS && !value.is_null()).then_some(Owned(value))
    }

    fn as_string(value: &Owned) -> Option<String> {
        unsafe {
            if CFGetTypeID(value.0) != CFString::type_id() {
                return None;
            }
            Some(CFString::wrap_under_get_rule(value.0 as CFStringRef).to_string())
        }
    }

    fn as_i64(value: &Owned) -> Option<i64> {
        unsafe {
            if CFGetTypeID(value.0) != CFNumber::type_id() {
                return None;
            }
            CFNumber::wrap_under_get_rule(value.0 as CFNumberRef).to_i64()
        }
    }

    fn as_range(value: &Owned) -> Option<CFRange> {
        let mut range = CFRange::default();
        let ok = unsafe {
            AXValueGetValue(
                value.0,
                AX_VALUE_CF_RANGE,
                &mut range as *mut CFRange as *mut c_void,
            )
        };
        (ok != 0).then_some(range)
    }

    /// `[location, location + length)` 这一段字(UTF-16 下标,和 AX 的一样)。
    fn string_for_range(element: AXUIElementRef, location: isize, length: isize) -> Option<String> {
        if length <= 0 {
            return Some(String::new());
        }
        let range = CFRange { location, length };
        let param = unsafe {
            AXValueCreate(AX_VALUE_CF_RANGE, &range as *const CFRange as *const c_void)
        };
        if param.is_null() {
            return None;
        }
        let param = Owned(param);
        let name = CFString::new("AXStringForRange");
        let mut value: CFTypeRef = std::ptr::null();
        let err = unsafe {
            AXUIElementCopyParameterizedAttributeValue(
                element,
                name.as_concrete_TypeRef(),
                param.0,
                &mut value,
            )
        };
        if err != AX_SUCCESS || value.is_null() {
            return None;
        }
        as_string(&Owned(value))
    }

    pub fn read_blocking() -> Option<CaretText> {
        use crate::permissions::{status_of, Permission};
        // 没给辅助功能权限时不问(问了也拿不到),打字那边会提示去授权。
        if !status_of(Permission::Accessibility).is_granted() {
            return None;
        }
        let system = unsafe { AXUIElementCreateSystemWide() };
        if system.is_null() {
            return None;
        }
        let system = Owned(system);
        unsafe { AXUIElementSetMessagingTimeout(system.0, 0.15) };
        let focused = attr(system.0, "AXFocusedUIElement")?;

        let role = attr(focused.0, "AXRole")
            .and_then(|v| as_string(&v))
            .unwrap_or_default();
        let subrole = attr(focused.0, "AXSubrole")
            .and_then(|v| as_string(&v))
            .unwrap_or_default();
        // 密码框不读;只读输入框(网页里的输入框也报这几种)。
        if role == "AXSecureTextField" || subrole == "AXSecureTextField" {
            return None;
        }
        if !matches!(role.as_str(), "AXTextField" | "AXTextArea" | "AXComboBox") {
            return None;
        }

        let Some(selection) = attr(focused.0, "AXSelectedTextRange").and_then(|v| as_range(&v))
        else {
            // 拿不到光标位置:读整个框的值,当光标在末尾。
            let all = attr(focused.0, "AXValue").and_then(|v| as_string(&v))?;
            return Some(CaretText {
                before: all,
                ..Default::default()
            });
        };
        let start = selection.location.max(0);
        let end = (selection.location + selection.length).max(start);
        let from = (start - BEFORE_CHARS as isize).max(0);
        let total = attr(focused.0, "AXNumberOfCharacters").and_then(|v| as_i64(&v));
        let after_len = match total {
            Some(n) => (n as isize - end).clamp(0, AFTER_CHARS as isize),
            None => AFTER_CHARS as isize,
        };

        if let Some(before) = string_for_range(focused.0, from, start - from) {
            let after = string_for_range(focused.0, end, after_len).unwrap_or_default();
            return Some(CaretText {
                before,
                after,
                exact: true,
                ..Default::default()
            });
        }
        // 不支持按范围取字的:拿整个值自己切(下标是 UTF-16 的)。
        let all: Vec<u16> = attr(focused.0, "AXValue")
            .and_then(|v| as_string(&v))?
            .encode_utf16()
            .collect();
        let clamp = |i: isize| (i.max(0) as usize).min(all.len());
        Some(CaretText {
            before: String::from_utf16_lossy(&all[clamp(from)..clamp(start)]),
            after: String::from_utf16_lossy(&all[clamp(end)..clamp(end + AFTER_CHARS as isize)]),
            exact: true,
            ..Default::default()
        })
    }
}

#[cfg(target_os = "linux")]
mod imp {
    pub use crate::atspi::read_focused as read_blocking;
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
mod imp {
    use super::CaretText;

    pub fn read_blocking() -> Option<CaretText> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tidy_keeps_the_end_before_and_the_start_after() {
        let text = CaretText {
            before: "旧".repeat(BEFORE_CHARS) + "新",
            after: "头".to_string() + &"尾".repeat(AFTER_CHARS),
            exact: true,
            ..Default::default()
        };
        let tidy = tidy(text);
        assert_eq!(tidy.before.chars().count(), BEFORE_CHARS);
        assert!(tidy.before.ends_with('新'));
        assert_eq!(tidy.after.chars().count(), AFTER_CHARS);
        assert!(tidy.after.starts_with('头'));
        assert!(tidy.exact);
    }

    #[test]
    fn tidy_turns_carriage_returns_into_newlines() {
        let tidy = tidy(CaretText {
            before: "第一段\r第二段\r\n第三段".into(),
            after: "后\r面".into(),
            nearby: "石枫\r\n接口\u{FFFC}改完了".into(),
            ..Default::default()
        });
        assert_eq!(tidy.before, "第一段\n第二段\n第三段");
        assert_eq!(tidy.after, "后\n面");
        assert_eq!(tidy.nearby, "石枫\n接口改完了");
    }

    fn text(before: &str, native_edit: bool) -> CaretText {
        CaretText {
            before: before.into(),
            exact: true,
            native_edit,
            ..Default::default()
        }
    }

    /// 2.10.0-beta.3 上记事本的第一句:框是空的,粘贴之后还是空的。
    #[test]
    fn an_empty_native_box_that_stays_empty_got_nothing() {
        assert_eq!(pasted(&text("", true), &text("", true), false), Pasted::No);
        assert_eq!(pasted(&text("上一句", true), &text("上一句", true), false), Pasted::No);
        assert_eq!(pasted(&text("", true), &text("这一句", true), false), Pasted::Yes);
    }

    /// 贴进去了、读到的框却不变的应用(VS Code 的编辑器):说错了用户会再贴一遍,宁可不说。
    #[test]
    fn other_boxes_are_trusted_only_after_they_were_seen_changing() {
        let empty = text("", false);
        assert_eq!(pasted(&empty, &empty, false), Pasted::CantTell);
        assert_eq!(pasted(&empty, &empty, true), Pasted::CantTell);
        // 只有占位符、标点的也不算有字
        let blank = text("\u{200B} 。", false);
        assert_eq!(pasted(&blank, &blank, true), Pasted::CantTell);
        let written = text("上一句", false);
        assert_eq!(pasted(&written, &written, false), Pasted::CantTell);
        assert_eq!(pasted(&written, &written, true), Pasted::No);
        assert_eq!(pasted(&written, &text("上一句。这一句", false), false), Pasted::Yes);
    }

    /// 自动再贴一次只对 Windows 自己的编辑框,而且光标位置要是读到的。
    #[test]
    fn only_a_native_box_with_a_known_caret_is_pasted_into_twice() {
        let native = text("上一句", true);
        let other = text("上一句", false);
        let value_only = CaretText {
            exact: false,
            ..native.clone()
        };
        assert!(safe_to_repeat(&native, &native));
        assert!(!safe_to_repeat(&other, &other));
        assert!(!safe_to_repeat(&native, &other), "焦点换到了别的框");
        assert!(!safe_to_repeat(&native, &value_only));
        // 弹提示照旧:这两种仍然算「没进去」
        assert_eq!(pasted(&native, &value_only, false), Pasted::No);
        assert_eq!(pasted(&other, &other, true), Pasted::No);
    }

    #[test]
    fn tidy_drops_embedded_object_placeholders() {
        let tidy = tidy(CaretText {
            before: "见\u{FFFC}这个链接".into(),
            after: "\u{FFFC}".into(),
            exact: true,
            ..Default::default()
        });
        assert_eq!(tidy.before, "见这个链接");
        assert_eq!(tidy.after, "");
    }
}
