//! 剪贴板这会儿有没有被别的程序占着(只有 Windows 有这回事)。
//!
//! Windows 的剪贴板一次只让一个程序打开。我们写完剪贴板,剪贴板历史、剪贴板管理工具这类程序会
//! 立刻打开它看看新内容;这时按下 Ctrl+V,目标应用打不开剪贴板,就什么都不贴、也不报错。实测
//! Windows 11 的记事本:被占 40 毫秒就丢一句,3 次丢 3 次;没被占的 6 次都贴进去了。
//! 所以粘贴前先等它空出来,见 lib.rs 的 `paste_when_free`。
//!
//! 等到了也不是每次都行:剪贴板一放开,那些程序又抢着打开,可能正好和粘贴撞上(先占 400 毫秒,36 次
//! 里丢 3 次;每次打开不到 1 毫秒,轮询看不全,多等一会儿也避不开)。所以贴完还要核对,确定没进去就
//! 再贴一次,见 `deliver_text`。

use std::time::Duration;

/// 最多等多久。正常的程序几毫秒到几十毫秒就放开了;到时候还占着的,多半是卡住了。
pub const WAIT_LIMIT: Duration = Duration::from_secs(1);
/// 多久看一次。
pub const POLL: Duration = Duration::from_millis(5);

/// 占着剪贴板的程序(`Ditto.exe`);打开它时没说自己是谁的,是空串。没被占着时 None。
///
/// 只试着打开再关上,不读也不改里面的内容。一次不到 1 毫秒。
#[cfg(target_os = "windows")]
pub fn holder() -> Option<String> {
    use std::ffi::c_void;
    use std::ptr::null_mut;
    #[link(name = "user32")]
    extern "system" {
        fn CreateWindowExW(
            ex_style: u32,
            class: *const u16,
            name: *const u16,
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
        fn OpenClipboard(hwnd: *mut c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn GetOpenClipboardWindow() -> *mut c_void;
        fn GetWindowThreadProcessId(hwnd: *mut c_void, process_id: *mut u32) -> u32;
    }
    /// 只收消息、不显示的窗口。
    const HWND_MESSAGE: isize = -3;

    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    unsafe {
        // 一定要拿自己的窗口去试。`OpenClipboard(NULL)` 在对方也是用 NULL 打开时会**成功**,
        // 随后的 CloseClipboard 还把人家的占用解除了 —— 看着像「没人占」,其实是撞开了门。
        let mine = CreateWindowExW(
            0,
            class.as_ptr(),
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE as *mut c_void,
            null_mut(),
            null_mut(),
            null_mut(),
        );
        if mine.is_null() {
            return None;
        }
        let holder = if OpenClipboard(mine) != 0 {
            CloseClipboard();
            None
        } else {
            let mut pid = 0u32;
            let window = GetOpenClipboardWindow();
            if !window.is_null() {
                GetWindowThreadProcessId(window, &mut pid);
            }
            Some(crate::context::process_name(pid))
        };
        DestroyWindow(mine);
        holder
    }
}

/// macOS、X11 的剪贴板没有「打开着」这回事。
#[cfg(not(target_os = "windows"))]
pub fn holder() -> Option<String> {
    None
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;
    use std::ffi::c_void;
    use std::sync::mpsc;

    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd: *mut c_void) -> i32;
        fn CloseClipboard() -> i32;
    }

    /// 对方用 NULL 打开(不说自己是谁)时也要认得出来,而且不能把人家的占用解除掉。
    #[test]
    fn notices_a_holder_without_a_window_and_leaves_it_alone() {
        let (held_tx, held_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let other = std::thread::spawn(move || unsafe {
            // CI 机器上别的程序也可能正开着,等一等。
            for _ in 0..400 {
                if OpenClipboard(std::ptr::null_mut()) != 0 {
                    held_tx.send(true).unwrap();
                    done_rx.recv().unwrap();
                    return CloseClipboard() != 0;
                }
                std::thread::sleep(POLL);
            }
            held_tx.send(false).unwrap();
            false
        });
        assert!(held_rx.recv().unwrap(), "测试自己打不开剪贴板");
        assert!(holder().is_some());
        assert!(holder().is_some(), "看一眼不能把对方的占用解除掉");
        done_tx.send(()).unwrap();
        assert!(other.join().unwrap(), "对方自己关的时候应该还占着");
        let free = (0..400).any(|_| {
            std::thread::sleep(POLL);
            holder().is_none()
        });
        assert!(free, "放开之后就不该再说被占着");
    }
}
