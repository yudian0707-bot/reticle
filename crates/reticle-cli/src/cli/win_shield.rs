//! Windows std 句柄「可继承」屏蔽（spawn 后台 serve 用）。
//!
//! Rust 在 Windows 上始终以 `bInheritHandles=TRUE` 启动子进程：后台拉起的
//! `reticle serve` 若继承了调用方的 stdout 管道写端，`reticle ... | head` 这类管道
//! 会永远等不到 EOF（CLI 早退出了，看起来像卡死）。spawn 瞬间临时清掉当前进程
//! std 句柄的 HANDLE_FLAG_INHERIT，spawn 完立即还原。

#[cfg(windows)]
pub(crate) struct StdHandleShield {
    saved: Vec<(isize, u32)>,
}

#[cfg(windows)]
impl StdHandleShield {
    pub(crate) fn new() -> Self {
        use std::ffi::c_void;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetStdHandle(which: u32) -> *mut c_void;
            fn GetHandleInformation(handle: *mut c_void, flags: *mut u32) -> i32;
            fn SetHandleInformation(handle: *mut c_void, mask: u32, flags: u32) -> i32;
        }
        const HANDLE_FLAG_INHERIT: u32 = 1;
        let mut saved = Vec::new();
        for which in [-10i32 as u32, -11i32 as u32, -12i32 as u32] {
            unsafe {
                let h = GetStdHandle(which);
                if h.is_null() || h as isize == -1 {
                    continue;
                }
                let mut flags: u32 = 0;
                if GetHandleInformation(h, &mut flags) == 0 || flags & HANDLE_FLAG_INHERIT == 0 {
                    continue;
                }
                if SetHandleInformation(h, HANDLE_FLAG_INHERIT, 0) != 0 {
                    saved.push((h as isize, flags));
                }
            }
        }
        Self { saved }
    }
}

#[cfg(windows)]
impl Drop for StdHandleShield {
    fn drop(&mut self) {
        #[link(name = "kernel32")]
        extern "system" {
            fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
        }
        for (h, flags) in self.saved.drain(..) {
            unsafe {
                SetHandleInformation(h as *mut std::ffi::c_void, 1, flags & 1);
            }
        }
    }
}
