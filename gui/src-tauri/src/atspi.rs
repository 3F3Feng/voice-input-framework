//! Linux:用 AT-SPI2(系统的无障碍接口,走 D-Bus)读光标前后的文字,caret.rs 的 Linux 实现。
//!
//! ## 焦点在哪
//!
//! AT-SPI 没有「现在焦点在哪」这种一问就答的接口(UI Automation 有 `GetFocusedElement`,
//! macOS 有 `AXFocusedUIElement`)。两条路:
//!
//! 1. 后台订阅 `object:state-changed:focused` 事件,记下最近拿到焦点的对象,读的时候直接问它;
//! 2. 每次读的时候从前台应用(状态是 ACTIVE 的窗口)往下找状态是 FOCUSED 的对象。
//!
//! 用的是 1。2 只能一层层 `GetChildren` + `GetState` 往下找,每个对象一来一回:GTK3、Firefox
//! 有一次查完的 Collection 接口,GTK4(GNOME 文本编辑器)和 Qt 没有,一个窗口几百个对象,
//! 150 毫秒不一定找得完,网页更没底。1 是 Orca 这类读屏软件的做法,GTK3/4、Qt、Firefox、
//! Chromium 都发这个事件;读的时候只问记下的那一个对象,五六个来回。代价是:
//!
//! - 要一条常驻的连接和一个后台线程(打开「读光标前后的文字」时才起,见 [`start_watching`]);
//! - 线程起来之前就已经在焦点里的输入框不知道,要等焦点动一下(切一下窗口、点一下)才认得;
//! - 应用只发有人听的事件,要向 AT-SPI 注册中心登记(`RegisterEvent`),之后各应用多发这一种
//!   事件,量很小。
//!
//! 记下的对象读之前再核对一遍:还是 FOCUSED、能编辑(EDITABLE)、不是密码框(PASSWORD_TEXT),
//! 所在进程不是本应用,X11 下还得是前台窗口的进程(焦点可能已经到了一个不发事件的应用里,
//! 比如 xterm、没开无障碍的 Chrome)。Wayland 下认不了前台窗口,这一条核对不了。
//!
//! ## 读不到的
//!
//! - Chrome、Electron 应用(VS Code)默认不建无障碍树,要打开系统的辅助功能支持才有
//!   (GNOME:`gsettings set org.gnome.desktop.interface toolkit-accessibility true`,
//!   再重开这些应用;或者带 `--force-renderer-accessibility` 启动);
//! - Flatpak 里的应用:它连 AT-SPI 走的是代理,认不出是哪个程序(「不读文字的应用」名单核对
//!   不了),不读;
//! - 没有接 AT-SPI 的(xterm、Alacritty 这类终端,自己画界面的应用)。
//!
//! 读不到就照旧用「最近输进这个窗口的几句」(context.rs)。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::{DynamicDeserialize, DynamicType, OwnedObjectPath, OwnedValue};

use crate::caret::{CaretText, AFTER_CHARS, BEFORE_CHARS};

const REGISTRY: &str = "org.a11y.atspi.Registry";
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const TEXT: &str = "org.a11y.atspi.Text";
const DBUS: &str = "org.freedesktop.DBus";

/// `AtspiRole` 里的密码框。
const ROLE_PASSWORD_TEXT: u32 = 40;
/// `AtspiStateType` 里用到的几个(`GetState` 回的是两个 u32 拼成的 64 位)。
const STATE_DEFUNCT: u32 = 6;
const STATE_EDITABLE: u32 = 7;
const STATE_FOCUSED: u32 = 12;
const STATE_READ_ONLY: u32 = 43;

/// 每个 D-Bus 调用最多等多久。读的那一侧外面另有 150 ms 的总限时(caret.rs),这里只是让
/// 碰上卡死的应用时读取线程也能早点回来,不一直挂着。
const METHOD_TIMEOUT: Duration = Duration::from_millis(500);

/// 一个可访问对象:它在 AT-SPI 总线上的连接名(`:1.42`)和对象路径。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Object {
    bus: String,
    path: String,
}

/// 连着的 AT-SPI 总线(读的时候也用这条连接)。没连上时 None。
static BUS: Mutex<Option<Connection>> = Mutex::new(None);
/// 最近拿到焦点、还没失去焦点的对象。
static FOCUSED: Mutex<Option<Object>> = Mutex::new(None);
static STARTED: AtomicBool = AtomicBool::new(false);

/// 起后台线程跟踪输入焦点(已经起过就什么都不做)。打开「读光标前后的文字」时调;
/// 越早起越好:起来之前就在焦点里的输入框要等焦点动一下才认得。
pub fn start_watching() {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("atspi-focus".into())
        .spawn(watch_forever);
    if spawned.is_err() {
        STARTED.store(false, Ordering::SeqCst);
    }
}

/// 连上、跟踪,断了隔一会儿重连。连不上时从 5 秒起每次多等一倍,最多 5 分钟,只记一次日志。
fn watch_forever() {
    const FIRST_RETRY: Duration = Duration::from_secs(5);
    let mut delay = FIRST_RETRY;
    let mut reported = false;
    loop {
        let result = watch();
        set_bus(None);
        if let Ok(mut focused) = FOCUSED.lock() {
            focused.take();
        }
        match result {
            Ok(()) => {
                crate::log_info!("[context] AT-SPI 的连接断了,稍后重连");
                delay = FIRST_RETRY;
                reported = false;
            }
            Err(e) => {
                if !reported {
                    crate::log_info!(
                        "[context] 连不上 AT-SPI,读不了光标前后的文字({}),之后在后台重试",
                        e
                    );
                    reported = true;
                }
            }
        }
        std::thread::sleep(delay);
        if reported {
            delay = (delay * 2).min(Duration::from_secs(300));
        }
    }
}

fn set_bus(bus: Option<Connection>) {
    if let Ok(mut slot) = BUS.lock() {
        *slot = bus;
    }
}

/// 连上 AT-SPI 总线,登记 focused 事件,一直收到连接断掉为止(断掉时 Ok)。
fn watch() -> zbus::Result<()> {
    // AT-SPI 有自己的一条总线,地址要先问会话总线上的 org.a11y.Bus(没起的话 D-Bus 会把它拉起来)。
    let address: String = {
        let session = Connection::session()?;
        let reply = session.call_method(
            Some("org.a11y.Bus"),
            "/org/a11y/bus",
            Some("org.a11y.Bus"),
            "GetAddress",
            &(),
        )?;
        let address = reply.body().deserialize()?;
        address
    };
    let bus = zbus::blocking::connection::Builder::address(address.as_str())?
        .method_timeout(METHOD_TIMEOUT)
        .build()?;
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.a11y.atspi.Event.Object")?
        .member("StateChanged")?
        .build();
    let events = MessageIterator::for_match_rule(rule, &bus, Some(256))?;
    // 应用(GTK、Qt、Firefox、Chromium 的桥)只发注册中心里有人登记过的事件。
    if let Err(e) = bus.call_method(
        Some(REGISTRY),
        "/org/a11y/atspi/registry",
        Some(REGISTRY),
        "RegisterEvent",
        &("object:state-changed:focused",),
    ) {
        crate::log_warn!("[context] 向 AT-SPI 登记焦点事件失败({}),有的应用可能读不到", e);
    }
    set_bus(Some(bus.clone()));
    crate::log_info!("[context] 已连上 AT-SPI,开始跟踪输入焦点");
    for message in events {
        let Ok(message) = message else {
            continue;
        };
        let header = message.header();
        let (Some(sender), Some(path)) = (header.sender(), header.path()) else {
            continue;
        };
        let Some((kind, gained)) = parse_state_changed(&message.body()) else {
            continue;
        };
        let object = Object {
            bus: sender.to_string(),
            path: path.to_string(),
        };
        if let Ok(mut focused) = FOCUSED.lock() {
            track(&mut focused, object, &kind, gained);
        }
    }
    Ok(())
}

/// `StateChanged` 信号的头两个参数:哪种状态、是得到(1)还是失去(0)。信号有两种样子:
/// at-spi2-core 2.47 起和 GTK4 发 `siiva{sv}`,老的发 `siiv(so)`;一台机器上两种都可能有。
fn parse_state_changed(body: &zbus::message::Body) -> Option<(String, bool)> {
    type Current = (String, i32, i32, OwnedValue, HashMap<String, OwnedValue>);
    type Legacy = (String, i32, i32, OwnedValue, (String, OwnedObjectPath));
    if let Ok((kind, detail1, ..)) = body.deserialize::<Current>() {
        return Some((kind, detail1 != 0));
    }
    let (kind, detail1, ..) = body.deserialize::<Legacy>().ok()?;
    Some((kind, detail1 != 0))
}

/// 记下拿到焦点的对象;记着的那个失去焦点时忘掉。别的对象失去焦点不管:两个应用之间切换时,
/// 「新的拿到」和「旧的失去」谁先到说不准。
fn track(focused: &mut Option<Object>, object: Object, kind: &str, gained: bool) {
    if kind != "focused" {
        return;
    }
    if gained {
        *focused = Some(object);
    } else if focused.as_ref() == Some(&object) {
        *focused = None;
    }
}

/// 读焦点输入框里光标前后的文字。会阻塞(D-Bus 来回),在 caret.rs 的读取线程里调。
/// `excluded` 是「不读文字的应用」名单,按焦点输入框所在进程的程序名核对(Wayland 下
/// 认不出前台应用,只能在这里核对)。
pub fn read_focused(excluded: &[String]) -> Option<CaretText> {
    start_watching();
    let bus = BUS.lock().ok()?.clone()?;
    let object = FOCUSED.lock().ok()?.clone()?;

    // 哪个进程的:本应用自己的、名单里的不读;X11 下和前台窗口不是同一个进程的不读。
    // 认不出是哪个程序的也不读(名单核对不了):别的用户的进程,或者 Flatpak 应用(它连 AT-SPI
    // 走 xdg-dbus-proxy 代理,问到的是代理的 pid)。
    let pid = call::<u32, _>(
        &bus,
        DBUS,
        "/org/freedesktop/DBus",
        DBUS,
        "GetConnectionUnixProcessID",
        &(object.bus.as_str(),),
    )?;
    if pid == std::process::id() {
        return None;
    }
    let program = crate::x11_window::process_exe_name(pid)?;
    if program == "xdg-dbus-proxy" || crate::context::is_excluded(&program, excluded) {
        return None;
    }
    if crate::hotkey::wayland_session().is_none() {
        if let Some(front) = crate::x11_window::active_pid() {
            if pid != front {
                return None;
            }
        }
    }

    let states: Vec<u32> = object_call(&bus, &object, ACCESSIBLE, "GetState", &())?;
    let role: u32 = object_call(&bus, &object, ACCESSIBLE, "GetRole", &())?;
    if !readable(&states, role) {
        return None;
    }
    let caret: i32 = text_property(&bus, &object, "CaretOffset")?;
    let count: Option<i32> = text_property(&bus, &object, "CharacterCount");
    let (start, end) = selection(&bus, &object).unwrap_or((caret, caret));
    let ((b0, b1), (a0, a1)) = spans(start, end, count);
    let before: String = if b1 > b0 {
        object_call(&bus, &object, TEXT, "GetText", &(b0, b1))?
    } else {
        String::new()
    };
    let after: String = if a1 > a0 {
        object_call(&bus, &object, TEXT, "GetText", &(a0, a1)).unwrap_or_default()
    } else {
        String::new()
    };
    if looks_masked(&before, &after) {
        return None;
    }
    Some(CaretText {
        before,
        after,
        exact: true,
        nearby: String::new(),
    })
}

/// 调一个方法,回的内容按 `T` 解出来;出错、解不出来都是 None。
fn call<T, B>(
    bus: &Connection,
    destination: &str,
    path: &str,
    interface: &str,
    method: &str,
    body: &B,
) -> Option<T>
where
    T: for<'d> DynamicDeserialize<'d>,
    B: serde::Serialize + DynamicType,
{
    let reply = bus
        .call_method(Some(destination), path, Some(interface), method, body)
        .ok()?;
    let value = reply.body().deserialize::<T>().ok();
    value
}

fn object_call<T, B>(bus: &Connection, object: &Object, interface: &str, method: &str, body: &B) -> Option<T>
where
    T: for<'d> DynamicDeserialize<'d>,
    B: serde::Serialize + DynamicType,
{
    call(bus, &object.bus, &object.path, interface, method, body)
}

/// Text 接口上的一个属性(`CaretOffset`、`CharacterCount`)。
fn text_property(bus: &Connection, object: &Object, name: &str) -> Option<i32> {
    let value: OwnedValue = object_call(
        bus,
        object,
        "org.freedesktop.DBus.Properties",
        "Get",
        &(TEXT, name),
    )?;
    i32::try_from(value).ok()
}

/// 有选中的字时是第一段选区的两头;没有时 None(用光标位置)。
fn selection(bus: &Connection, object: &Object) -> Option<(i32, i32)> {
    let n: i32 = object_call(bus, object, TEXT, "GetNSelections", &())?;
    if n < 1 {
        return None;
    }
    let (start, end): (i32, i32) = object_call(bus, object, TEXT, "GetSelection", &(0i32,))?;
    Some((start.min(end), start.max(end)))
}

fn has_state(states: &[u32], state: u32) -> bool {
    states
        .get((state / 32) as usize)
        .is_some_and(|word| (word & (1u32 << (state % 32))) != 0)
}

/// 能读:有焦点、能编辑、不是密码框、对象还在。
fn readable(states: &[u32], role: u32) -> bool {
    role != ROLE_PASSWORD_TEXT
        && has_state(states, STATE_FOCUSED)
        && has_state(states, STATE_EDITABLE)
        && !has_state(states, STATE_READ_ONLY)
        && !has_state(states, STATE_DEFUNCT)
}

/// 光标前、后各取哪一段(AT-SPI 的偏移按字符算,不按字节):选区开头往前 [`BEFORE_CHARS`] 个字,
/// 选区末尾往后 [`AFTER_CHARS`] 个字。知道总字数时不超出去(有的应用给超出的范围会报错)。
fn spans(start: i32, end: i32, count: Option<i32>) -> ((i32, i32), (i32, i32)) {
    let start = start.max(0);
    let end = end.max(start);
    let count = count.filter(|&c| c >= 0);
    let (start, end) = match count {
        Some(c) => (start.min(c), end.min(c)),
        None => (start, end),
    };
    let before = ((start - BEFORE_CHARS as i32).max(0), start);
    let after_end = end.saturating_add(AFTER_CHARS as i32);
    let after = (end, count.map_or(after_end, |c| after_end.min(c)));
    (before, after)
}

/// 读到的全是圆点、星号:多半是没报成密码框的密码框(读出来的是掩码),当没读到。
fn looks_masked(before: &str, after: &str) -> bool {
    let mut chars = before.chars().chain(after.chars()).filter(|c| !c.is_whitespace()).peekable();
    chars.peek().is_some() && chars.all(|c| matches!(c, '•' | '●' | '∙' | '⏺' | '*'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(bus: &str, path: &str) -> Object {
        Object {
            bus: bus.into(),
            path: path.into(),
        }
    }

    #[test]
    fn focus_follows_gained_and_lost_events() {
        let mut focused = None;
        let gedit = obj(":1.20", "/org/a11y/atspi/accessible/42");
        let firefox = obj(":1.31", "/org/a11y/atspi/accessible/7");
        track(&mut focused, gedit.clone(), "focused", true);
        assert_eq!(focused, Some(gedit.clone()));
        // 切到 Firefox:新的先到、旧的后到,不能把新的冲掉
        track(&mut focused, firefox.clone(), "focused", true);
        track(&mut focused, gedit.clone(), "focused", false);
        assert_eq!(focused, Some(firefox.clone()));
        // 别的状态变化不管
        track(&mut focused, gedit.clone(), "selected", true);
        assert_eq!(focused, Some(firefox.clone()));
        // 记着的那个失去焦点(切到了不发事件的应用):忘掉
        track(&mut focused, firefox, "focused", false);
        assert_eq!(focused, None);
    }

    #[test]
    fn states_are_a_64_bit_set_in_two_words() {
        let focused_editable = (1 << STATE_FOCUSED) | (1 << STATE_EDITABLE);
        assert!(has_state(&[focused_editable, 0], STATE_FOCUSED));
        assert!(!has_state(&[focused_editable, 0], STATE_DEFUNCT));
        // READ_ONLY(43)在第二个字里
        assert!(has_state(&[0, 1 << (STATE_READ_ONLY - 32)], STATE_READ_ONLY));
        // 只给了一个字也不能越界
        assert!(!has_state(&[focused_editable], STATE_READ_ONLY));
        assert!(!has_state(&[], STATE_FOCUSED));
    }

    #[test]
    fn only_focused_editable_non_password_objects_are_read() {
        const ENTRY: u32 = 79;
        const TERMINAL: u32 = 60;
        let ok = [(1 << STATE_FOCUSED) | (1 << STATE_EDITABLE), 0];
        assert!(readable(&ok, ENTRY));
        assert!(readable(&ok, TERMINAL));
        assert!(!readable(&ok, ROLE_PASSWORD_TEXT));
        // 没有焦点了(切走了)、不能编辑(网页正文)
        assert!(!readable(&[1 << STATE_EDITABLE, 0], ENTRY));
        assert!(!readable(&[1 << STATE_FOCUSED, 0], ENTRY));
        // 只读的、已经销毁的
        assert!(!readable(&[ok[0], 1 << (STATE_READ_ONLY - 32)], ENTRY));
        assert!(!readable(&[ok[0] | (1 << STATE_DEFUNCT), 0], ENTRY));
    }

    #[test]
    fn spans_stay_inside_the_text() {
        // 光标在中间
        assert_eq!(spans(500, 500, Some(1000)), ((200, 500), (500, 600)));
        // 开头、结尾附近
        assert_eq!(spans(10, 10, Some(20)), ((0, 10), (10, 20)));
        assert_eq!(spans(0, 0, Some(0)), ((0, 0), (0, 0)));
        // 选中了一段:前文到选区开头,后文从选区末尾
        assert_eq!(spans(400, 450, Some(1000)), ((100, 400), (450, 550)));
        // 不知道总字数:后文就往后取 AFTER_CHARS 个,让应用自己截
        assert_eq!(spans(5, 5, None), ((0, 5), (5, 105)));
        assert_eq!(spans(5, 5, Some(-1)), ((0, 5), (5, 105)));
        // 应用给了离谱的值
        assert_eq!(spans(-1, -1, Some(30)), ((0, 0), (0, 30)));
        assert_eq!(spans(50, 40, Some(30)), ((0, 30), (30, 30)));
        assert_eq!(spans(i32::MAX, i32::MAX, None), ((i32::MAX - 300, i32::MAX), (i32::MAX, i32::MAX)));
    }

    #[test]
    fn masked_text_is_not_sent() {
        assert!(looks_masked("•••••", ""));
        assert!(looks_masked("●●●", "●"));
        assert!(looks_masked("****", " "));
        assert!(!looks_masked("密码是 ****", ""));
        assert!(!looks_masked("", ""));
        assert!(!looks_masked("  ", "\n"));
        assert!(!looks_masked("今天天气不错", ""));
    }
}
