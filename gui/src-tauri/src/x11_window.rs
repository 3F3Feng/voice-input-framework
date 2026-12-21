//! Linux / X11:现在在前台的是哪个窗口(上下文感知用,见 context.rs 的 `foreground()`)。
//!
//! 按 EWMH 读根窗口的 `_NET_ACTIVE_WINDOW`,再读这个窗口的:
//!
//! - 标题:`_NET_WM_NAME`(UTF8_STRING),没有就用老的 `WM_NAME`(Latin-1);
//! - 进程:`_NET_WM_PID`,应用名取 `/proc/<pid>/exe` 的文件名(`comm` 会被截到 15 个字节,
//!   `gnome-terminal-server` 变成 `gnome-terminal-`)。解释器跑的(`python3`、`java`、`mono`)
//!   和对不上号的 pid(Flatpak 有自己的 pid 命名空间,报上来的 pid 在外面是别的进程)改用
//!   `WM_CLASS`。
//!
//! 每次现连一个 X 连接(本机 Unix socket,一毫秒上下),问完就断:一句话只问两次,不值得
//! 为它维护一条长连接、处理 X 服务重启。Wayland 会话不走这里(拿不到别的应用的窗口)。

use std::os::unix::fs::MetadataExt;

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{Atom, AtomEnum, ConnectionExt, GetPropertyReply, Window};
use x11rb::rust_connection::RustConnection;

/// 前台窗口的样子。拿不到的项是空串 / None。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveWindow {
    pub pid: Option<u32>,
    /// 应用名(进程的可执行文件名,见模块说明)。
    pub app: String,
    /// 原样的标题(还没过 `normalize_title`)。
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Active {
    Window(ActiveWindow),
    /// 窗口管理器说现在没有前台窗口(焦点在桌面上)。
    NoWindow,
    /// 问不出来:连不上 X、窗口管理器不支持 EWMH、窗口刚好关了。
    Unknown,
}

/// 现在的前台窗口。
pub fn active_window() -> Active {
    let Ok((conn, screen)) = x11rb::connect(None) else {
        return Active::Unknown;
    };
    query(&conn, screen).unwrap_or(Active::Unknown)
}

/// 只要前台窗口的 pid(读光标文字时核对焦点对象是不是前台这个进程的)。
pub fn active_pid() -> Option<u32> {
    match active_window() {
        Active::Window(w) => w.pid,
        _ => None,
    }
}

type Error = Box<dyn std::error::Error>;

fn query(conn: &RustConnection, screen: usize) -> Result<Active, Error> {
    let root = conn.setup().roots.get(screen).ok_or("没有这个 screen")?.root;
    // 不存在的 atom 不新建(only_if_exists):没有 `_NET_ACTIVE_WINDOW` 说明窗口管理器不支持 EWMH。
    let net_active = atom(conn, b"_NET_ACTIVE_WINDOW")?;
    if net_active == 0 {
        return Ok(Active::Unknown);
    }
    let active = conn
        .get_property(false, root, net_active, AtomEnum::WINDOW, 0, 1)?
        .reply()?;
    let Some(window) = first_u32(&active) else {
        return Ok(Active::Unknown);
    };
    if window == 0 {
        return Ok(Active::NoWindow);
    }

    let utf8 = atom(conn, b"UTF8_STRING")?;
    let net_name = atom(conn, b"_NET_WM_NAME")?;
    let net_pid = atom(conn, b"_NET_WM_PID")?;

    let mut title = String::new();
    if let Some(name) = property(conn, window, net_name, AtomEnum::ANY.into(), 1024)? {
        title = decode_text(&name.value, utf8 != 0 && name.type_ == utf8);
    }
    if title.is_empty() {
        if let Some(name) = property(conn, window, AtomEnum::WM_NAME.into(), AtomEnum::ANY.into(), 1024)? {
            title = decode_text(&name.value, utf8 != 0 && name.type_ == utf8);
        }
    }
    let pid = property(conn, window, net_pid, AtomEnum::CARDINAL.into(), 1)?
        .as_ref()
        .and_then(first_u32)
        .filter(|&p| p != 0);
    let class = property(conn, window, AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into(), 256)?
        .map(|c| wm_class_name(&c.value))
        .unwrap_or_default();
    let exe = pid.and_then(process_exe_name);
    Ok(Active::Window(ActiveWindow {
        pid,
        app: app_name(exe.as_deref(), &class),
        title,
    }))
}

fn atom(conn: &RustConnection, name: &[u8]) -> Result<Atom, Error> {
    Ok(conn.intern_atom(true, name)?.reply()?.atom)
}

/// 读一个属性;atom 不存在(0)或者窗口上没有这个属性时 None。`long_length` 按 32 位计。
fn property(
    conn: &RustConnection,
    window: Window,
    property: Atom,
    type_: Atom,
    long_length: u32,
) -> Result<Option<GetPropertyReply>, Error> {
    if property == 0 {
        return Ok(None);
    }
    let reply = conn
        .get_property(false, window, property, type_, 0, long_length)?
        .reply()?;
    Ok((reply.type_ != 0).then_some(reply))
}

fn first_u32(reply: &GetPropertyReply) -> Option<u32> {
    reply.value32().and_then(|mut v| v.next())
}

/// 标题的字节变成字符串:UTF8_STRING 按 UTF-8,其余(`WM_NAME` 常见的 STRING)按 Latin-1。
/// 去掉末尾的 NUL(有的应用把 C 字符串的结尾也存进去了)。
pub fn decode_text(bytes: &[u8], utf8: bool) -> String {
    let end = bytes.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    let bytes = &bytes[..end];
    if utf8 {
        String::from_utf8_lossy(bytes).into_owned()
    } else {
        bytes.iter().map(|&b| b as char).collect()
    }
}

/// `WM_CLASS` 是「实例名\0类名\0」两段,取类名(`gedit\0Gedit\0` → `Gedit`),没有就取实例名。
pub fn wm_class_name(bytes: &[u8]) -> String {
    let parts: Vec<String> = bytes
        .split(|&b| b == 0)
        .map(|p| decode_text(p, true).trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    parts.get(1).or(parts.first()).cloned().unwrap_or_default()
}

/// 进程的可执行文件名。不是本用户的进程时 None:多半是沙盒里报上来的 pid(Flatpak 有自己的
/// pid 命名空间,里面的 2 号在外面是内核线程),对不上号。atspi.rs 也用它认焦点输入框是哪个程序的。
pub fn process_exe_name(pid: u32) -> Option<String> {
    let dir = std::path::PathBuf::from(format!("/proc/{pid}"));
    let me = std::fs::metadata("/proc/self").ok()?.uid();
    if std::fs::metadata(&dir).ok()?.uid() != me {
        return None;
    }
    let exe = std::fs::read_link(dir.join("exe"))
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let comm = std::fs::read_to_string(dir.join("comm")).ok();
    exe_file_name(exe.as_deref(), comm.as_deref())
}

/// `/usr/libexec/gnome-terminal-server` → `gnome-terminal-server`;可执行文件被替换过时
/// 内核在后面加的「 (deleted)」去掉。读不到 exe 时退到 `comm`。
pub fn exe_file_name(exe: Option<&str>, comm: Option<&str>) -> Option<String> {
    let from_exe = exe
        .map(|e| e.strip_suffix(" (deleted)").unwrap_or(e))
        .and_then(|e| e.rsplit('/').next())
        .map(str::trim)
        .filter(|n| !n.is_empty());
    let from_comm = comm.map(str::trim).filter(|n| !n.is_empty());
    from_exe.or(from_comm).map(str::to_string)
}

/// 应用名:可执行文件名;是解释器(`python3.12`、`java`、`mono-sgen`)或者拿不到时用 `WM_CLASS`。
pub fn app_name(exe: Option<&str>, wm_class: &str) -> String {
    match exe {
        Some(exe) if !is_interpreter(exe) || wm_class.is_empty() => exe.to_string(),
        _ => wm_class.to_string(),
    }
}

/// 跑别的程序的解释器 / 运行时:看它的名字认不出是哪个应用。
fn is_interpreter(exe: &str) -> bool {
    const NAMES: [&str; 9] = ["python", "java", "mono", "node", "perl", "ruby", "wine", "bash", "sh"];
    let exe = exe.to_ascii_lowercase();
    NAMES.iter().any(|n| match exe.strip_prefix(n) {
        // `python3.12`、`mono-sgen`、`wine64` 算;`shotwell`、`nodepad` 不算
        Some(rest) => rest.is_empty() || rest.starts_with(|c: char| c.is_ascii_digit() || c == '.' || c == '-'),
        None => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_decode_as_utf8_or_latin1() {
        assert_eq!(decode_text("无标题文档 - gedit".as_bytes(), true), "无标题文档 - gedit");
        // WM_NAME 是 STRING(Latin-1):0xE9 是 é,不能当 UTF-8 解成乱码
        assert_eq!(decode_text(b"caf\xe9", false), "café");
        // 末尾的 NUL 去掉,中间的保留不动也不至于出错
        assert_eq!(decode_text(b"notes\0\0", true), "notes");
        assert_eq!(decode_text(b"", true), "");
        assert_eq!(decode_text(b"\0", false), "");
        // 不是合法 UTF-8 的也不能崩
        assert_eq!(decode_text(b"ok\xff", true), "ok\u{fffd}");
    }

    #[test]
    fn wm_class_prefers_the_class_part() {
        assert_eq!(wm_class_name(b"gedit\0Gedit\0"), "Gedit");
        assert_eq!(wm_class_name(b"Navigator\0firefox\0"), "firefox");
        assert_eq!(wm_class_name(b"keepassxc\0"), "keepassxc");
        assert_eq!(wm_class_name(b"\0\0"), "");
        assert_eq!(wm_class_name(b""), "");
    }

    #[test]
    fn exe_file_name_takes_the_last_path_part() {
        assert_eq!(
            exe_file_name(Some("/usr/libexec/gnome-terminal-server"), Some("gnome-terminal-\n")).as_deref(),
            Some("gnome-terminal-server")
        );
        assert_eq!(
            exe_file_name(Some("/snap/firefox/5000/usr/lib/firefox/firefox"), None).as_deref(),
            Some("firefox")
        );
        // 升级后旧的可执行文件被换掉了
        assert_eq!(
            exe_file_name(Some("/opt/google/chrome/chrome (deleted)"), None).as_deref(),
            Some("chrome")
        );
        // 读不到 exe(别的用户的进程)退到 comm
        assert_eq!(exe_file_name(None, Some("gedit\n")).as_deref(), Some("gedit"));
        assert_eq!(exe_file_name(None, Some("  ")), None);
        assert_eq!(exe_file_name(None, None), None);
    }

    #[test]
    fn interpreters_fall_back_to_wm_class() {
        assert_eq!(app_name(Some("gnome-text-editor"), "org.gnome.TextEditor"), "gnome-text-editor");
        assert_eq!(app_name(Some("python3.12"), "Meld"), "Meld");
        assert_eq!(app_name(Some("mono-sgen"), "KeePass2"), "KeePass2");
        assert_eq!(app_name(Some("java"), "jetbrains-idea"), "jetbrains-idea");
        // 名字只是这几个开头的不算解释器
        assert_eq!(app_name(Some("shotwell"), "Shotwell"), "shotwell");
        assert_eq!(app_name(Some("nodepad"), "Nodepad"), "nodepad");
        // 解释器但没有 WM_CLASS:总比空着好
        assert_eq!(app_name(Some("python3"), ""), "python3");
        // 没有 pid(老的 X 客户端)或 pid 对不上号
        assert_eq!(app_name(None, "XTerm"), "XTerm");
        assert_eq!(app_name(None, ""), "");
    }
}
