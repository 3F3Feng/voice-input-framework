//! 上一句自动输进去之后,用户按过键、点过鼠标没有。
//!
//! 给读不到光标前文字的应用补标点用(微信 4.x 的整个窗口只露出两个空面板,没有输入框也没有
//! 文字,见 context.rs 的 `separator_for`):输进去之后什么都没碰过,光标就还停在那一句末尾,
//! 前文就是那一句;按过回车、点过「发送」、挪过光标、自己打过字,就不知道前面是什么了。
//!
//! 只有「碰过 / 没碰过」一个结果,不记是哪个键。只在一句话输进去之后才看,碰过一次就不再看。
//! 看键盘的是快捷键那个轮询线程(hotkey.rs),不装钩子。目前只有 Windows;其它平台一律当成
//! 「碰过」,也就是读不到光标文字就不补标点。

#[cfg(target_os = "windows")]
pub use imp::{arm, cursor_in_own_area, disarm, poll, set_own_area, untouched, watched_keys};

#[cfg(not(target_os = "windows"))]
pub fn arm() {}
#[cfg(not(target_os = "windows"))]
pub fn disarm() {}
#[cfg(not(target_os = "windows"))]
pub fn untouched() -> bool {
    false
}

#[cfg(target_os = "windows")]
mod imp {
    use crate::caret_edit::Rect;
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
    use std::sync::Mutex;

    /// 没在看:还没输进去过,或者正在输。
    const OFF: u8 = 0;
    /// 在看,到现在还没碰过。
    const WATCHING: u8 = 1;
    /// 碰过了。
    const TOUCHED: u8 = 2;

    struct Watch {
        state: AtomicU8,
        /// 开始看之后轮询线程真的看过一眼。没设快捷键时线程没起来,不能当成「没碰过」。
        polled: AtomicBool,
    }

    static WATCH: Watch = Watch::new();

    impl Watch {
        const fn new() -> Self {
            Self {
                state: AtomicU8::new(OFF),
                polled: AtomicBool::new(false),
            }
        }

        fn disarm(&self) {
            self.state.store(OFF, Ordering::SeqCst);
        }

        fn arm(&self) {
            self.polled.store(false, Ordering::SeqCst);
            self.state.store(WATCHING, Ordering::SeqCst);
        }

        fn poll(&self, keys: &[i32], pressed: impl Fn(i32) -> bool) {
            if self.state.load(Ordering::SeqCst) != WATCHING {
                return;
            }
            if keys.iter().any(|vk| pressed(*vk)) {
                let _ = self.state.compare_exchange(
                    WATCHING,
                    TOUCHED,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                );
            }
            self.polled.store(true, Ordering::SeqCst);
        }

        fn untouched(&self) -> bool {
            self.state.load(Ordering::SeqCst) == WATCHING && self.polled.load(Ordering::SeqCst)
        }
    }

    /// 候选条(alt_popup.rs)现在占着屏幕上哪一块。在它上面点鼠标是在选备选,不算碰过。
    static OWN_AREA: Mutex<Option<Rect>> = Mutex::new(None);

    pub fn set_own_area(area: Option<Rect>) {
        if let Ok(mut own) = OWN_AREA.lock() {
            *own = area;
        }
    }

    /// 鼠标现在在候选条上。
    pub fn cursor_in_own_area() -> bool {
        #[repr(C)]
        struct Point {
            x: i32,
            y: i32,
        }
        #[link(name = "user32")]
        extern "system" {
            fn GetCursorPos(point: *mut Point) -> i32;
        }
        let Some(area) = OWN_AREA.lock().ok().and_then(|a| *a) else {
            return false;
        };
        let mut at = Point { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut at) != 0 && area.contains(at.x, at.y) }
    }

    const VK_RETURN: i32 = 0x0D;
    /// 鼠标的五个按钮。
    fn is_mouse(vk: i32) -> bool {
        matches!(vk, 0x01 | 0x02 | 0x04..=0x06)
    }

    /// 会改变文字、挪动光标或者把消息发出去的键,加上鼠标的几个按钮。单独按 Ctrl / Shift /
    /// Alt / Win、大小写锁定、输入法切换、音量键不算:它们自己什么都不改,组合键里总有
    /// 另一个键在这张表里。
    fn matters(vk: i32) -> bool {
        matches!(vk,
            0x01 | 0x02 | 0x04..=0x06          // 鼠标左、右、中、侧键
            | 0x08 | 0x09 | 0x0C | 0x0D | 0x1B // 退格、Tab、Clear、回车、Esc
            | 0x20..=0x28                      // 空格、翻页、End、Home、方向键
            | 0x2D | 0x2E                      // Insert、Delete
            | 0x30..=0x39 | 0x41..=0x5A        // 数字、字母
            | 0x5D | 0x60..=0x6F               // 菜单键、小键盘
            | 0x70..=0x7B                      // F1–F12
            | 0xBA..=0xC0 | 0xDB..=0xDF | 0xE2 // 标点
            | 0xE7                             // 别的程序直接送进来的字(VK_PACKET)
        )
    }

    /// 要看哪些键。快捷键自己不算,不然按下它开始说下一句就成了「碰过」。快捷键里有回车时
    /// 回车照样看:分不清是录音还是发送,宁可不补。
    pub fn watched_keys(hotkey: &[i32]) -> Vec<i32> {
        (0x01..=0xFE)
            .filter(|vk| matters(*vk) && (*vk == VK_RETURN || !hotkey.contains(vk)))
            .collect()
    }

    /// 现在按着,或者上次问过之后按过(最低位;两次轮询之间的快速一敲靠它)。
    fn pressed(vk: i32) -> bool {
        #[link(name = "user32")]
        extern "system" {
            fn GetAsyncKeyState(vKey: i32) -> i16;
        }
        unsafe { GetAsyncKeyState(vk) != 0 }
    }

    /// 要往窗口里输字了:先停下,别把我们自己模拟的按键算进去。
    pub fn disarm() {
        WATCH.disarm();
    }

    /// 输完了,从现在开始看。调用方要先等模拟的按键落定(几十毫秒)。
    pub fn arm() {
        // 把攒着的「按过」标记清掉:里面有我们刚模拟的 Ctrl+V。
        for vk in 0x01..=0xFE {
            let _ = pressed(vk);
        }
        WATCH.arm();
    }

    /// 轮询线程每一轮调一次。没在看的时候只读一个原子变量。
    pub fn poll(keys: &[i32]) {
        WATCH.poll(keys, |vk| {
            pressed(vk) && !(is_mouse(vk) && cursor_in_own_area())
        });
    }

    /// 上一句输进去之后什么都没碰过(快捷键不算)。拿不准时 false。
    pub fn untouched() -> bool {
        WATCH.untouched()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// 用自己的一份状态:全局那份 context.rs 的测试也会动,测试是并行跑的。
        #[test]
        fn enter_or_a_click_after_the_output_counts_as_touched() {
            let keys = watched_keys(&[]);
            let watch = Watch::new();
            assert!(!watch.untouched());

            watch.arm();
            // 轮询线程还没看过:不能当成没碰过
            assert!(!watch.untouched());
            watch.poll(&keys, |_| false);
            assert!(watch.untouched());

            watch.poll(&keys, |vk| vk == VK_RETURN);
            assert!(!watch.untouched());
            // 碰过就是碰过,后来松开了也不算没碰过
            watch.poll(&keys, |_| false);
            assert!(!watch.untouched());

            // 又输了一句,重新开始;鼠标点一下也算
            watch.arm();
            watch.poll(&keys, |_| false);
            assert!(watch.untouched());
            watch.poll(&keys, |vk| vk == 0x01);
            assert!(!watch.untouched());

            // 正在输的时候不看,模拟的 Ctrl+V 不算
            watch.disarm();
            watch.poll(&keys, |_| true);
            assert!(!watch.untouched());
            assert_eq!(watch.state.load(Ordering::SeqCst), OFF);
        }

        #[test]
        fn the_hotkey_and_bare_modifiers_are_not_watched() {
            let all = watched_keys(&[]);
            for vk in [0x01, 0x08, VK_RETURN, 0x25, 0x41, 0x60, 0xBE] {
                assert!(all.contains(&vk), "{vk:#x}");
            }
            // Shift / Ctrl / Alt(不分和分左右)、Win、CapsLock、音量键
            for vk in [0x10, 0x11, 0x12, 0x14, 0x5B, 0xA0, 0xA2, 0xA4, 0xAF] {
                assert!(!all.contains(&vk), "{vk:#x}");
            }
            // 快捷键 F9:按它开始说下一句,不算碰过
            assert!(!watched_keys(&[0x78]).contains(&0x78));
            // 快捷键里有回车也照样看回车
            assert!(watched_keys(&[VK_RETURN]).contains(&VK_RETURN));
        }

        /// 在候选条上点鼠标是在选备选;键盘不管鼠标在哪都算碰过。
        #[test]
        fn only_mouse_buttons_can_be_ours() {
            assert!([0x01, 0x02, 0x04, 0x05, 0x06].into_iter().all(is_mouse));
            assert!(![0x03, 0x08, VK_RETURN, 0x41].into_iter().any(is_mouse));
            // 没弹着候选条时,鼠标在哪都不算在它上面
            set_own_area(None);
            assert!(!cursor_in_own_area());
        }

        /// 确认 user32 的函数链接得上、调用不出事(Windows CI 上跑)。
        #[test]
        fn asking_the_real_keyboard_works() {
            let _ = pressed(0x41);
        }
    }
}
