//! 进程存活判断（供 Space 锁识别「过期持有者」用）。
//!
//! 为什么不用 `sysinfo` 之类的新依赖：这里只需要一个 pid 是否还活着，
//! Windows 走 `OpenProcess` + `GetExitCodeProcess`，Unix 走 `kill(pid, 0)`。

/// 判断 pid 对应的进程是否还活着。
///
/// 注意：pid 会被系统复用，所以「活着」只能作为**辅助**判据——
/// 真正决定要不要抢占锁的是「持锁记录的时间戳是否过期」（见 [`crate::lock`]）。
pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        // SAFETY: 只调用 kernel32 的进程查询接口。
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut code: u32 = 0;
            let ok = GetExitCodeProcess(handle, &mut code);
            CloseHandle(handle);
            if ok == 0 {
                return false;
            }
            // STILL_ACTIVE = 259
            code == 259
        }
    }
    #[cfg(unix)]
    {
        // SAFETY: kill(pid, 0) 只做权限/存在性探测，不会发信号。
        unsafe { kill(pid as i32, 0) == 0 }
    }
}

#[cfg(windows)]
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut std::ffi::c_void;
    fn GetExitCodeProcess(handle: *mut std::ffi::c_void, code: *mut u32) -> i32;
    fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
}

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}
