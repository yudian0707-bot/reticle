//! Windows：spawn 期间临时清掉当前进程 std 句柄的「可继承」标志（从 kernel/mod.rs 拆出）。
//!
//! 为什么需要它：Rust 的 `Command` 在 Windows 上始终以 `bInheritHandles=TRUE` 启动子进程，
//! 于是**所有**可继承句柄都会漏给 Chrome / Obscura / `reticle serve`——即使子进程 stdio 设成 NUL。
//! 后果是后台进程一直持有调用方 stdout/stderr 管道的写端，`reticle open | cat` 永远等不到 EOF。

#[cfg(windows)]
mod win_inherit {
    use std::ffi::c_void;

    const HANDLE_FLAG_INHERIT: u32 = 1;
    const STD_INPUT_HANDLE: u32 = -10i32 as u32;
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;
    const INVALID_HANDLE_VALUE: isize = -1;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(which: u32) -> *mut c_void;
        fn GetHandleInformation(handle: *mut c_void, flags: *mut u32) -> i32;
        fn SetHandleInformation(handle: *mut c_void, mask: u32, flags: u32) -> i32;
    }

    /// 作用域结束后自动恢复原状态。
    pub struct HandleShield {
        saved: Vec<(*mut c_void, u32)>,
    }

    impl Default for HandleShield {
        fn default() -> Self {
            Self::new()
        }
    }

    impl HandleShield {
        pub fn new() -> Self {
            let mut saved = Vec::new();
            for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                // SAFETY: 只调用 kernel32 的句柄查询/设置接口，参数均为当前进程 std 句柄。
                unsafe {
                    let handle = GetStdHandle(which);
                    if handle.is_null() || handle as isize == INVALID_HANDLE_VALUE {
                        continue;
                    }
                    let mut flags: u32 = 0;
                    if GetHandleInformation(handle, &mut flags) == 0 {
                        continue;
                    }
                    if flags & HANDLE_FLAG_INHERIT == 0 {
                        continue;
                    }
                    if SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) != 0 {
                        saved.push((handle, flags));
                    }
                }
            }
            Self { saved }
        }
    }

    impl Drop for HandleShield {
        fn drop(&mut self) {
            for (handle, flags) in self.saved.drain(..) {
                // SAFETY: 句柄来自本结构体创建时的查询，仍属于当前进程。
                unsafe {
                    SetHandleInformation(handle, HANDLE_FLAG_INHERIT, flags & HANDLE_FLAG_INHERIT);
                }
            }
        }
    }
}

#[cfg(windows)]
pub use win_inherit::HandleShield;

/// 非 Windows：同 API 的空实现（调用方无需 cfg 分支）。
#[cfg(not(windows))]
pub struct HandleShield;
#[cfg(not(windows))]
impl Default for HandleShield {
    fn default() -> Self {
        Self::new()
    }
}
#[cfg(not(windows))]
impl HandleShield {
    pub fn new() -> Self {
        Self
    }
}
