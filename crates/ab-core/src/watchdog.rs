//! 进程级看门狗：给整个命令一个**硬上限**，超时打印诊断并退出。
//!
//! 为什么还需要它（明明每个异步等待都有 `tokio::time::timeout`）：
//! `timeout` 只在 future 回到 `await` 点时才可能生效，一旦某处踩到**同步阻塞**
//! （子进程 `output()`、文件锁自旋、第三方库内部忙等），整个运行时会被钉在
//! 那个线程上，任何 async 超时都救不回来。看门狗是独立 OS 线程，不依赖运行时，
//! 到点就 `exit`，保证「任何情况下命令都会结束」。
//!
//! 同时把当前阶段记下来（[`stage`]），超时时能直接说清卡在哪一步——
//! 这正是「40 秒无输出然后挂死」这类问题最难排查的地方。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 默认硬上限（秒），可用环境变量 `AGENT_BROWSER_TIMEOUT_SECS` 覆盖。
pub const DEFAULT_LIMIT_SECS: u64 = 120;

static DONE: AtomicBool = AtomicBool::new(false);
static STAGE: OnceLock<Mutex<&'static str>> = OnceLock::new();
static START: OnceLock<Instant> = OnceLock::new();

fn stage_slot() -> &'static Mutex<&'static str> {
    STAGE.get_or_init(|| Mutex::new("启动"))
}

/// 记录当前阶段（只在阶段切换时调用，不要放进热循环）。
pub fn stage(name: &'static str) {
    if let Ok(mut guard) = stage_slot().lock() {
        *guard = name;
    }
}

/// 读取当前阶段。
pub fn current_stage() -> &'static str {
    stage_slot().lock().map(|g| *g).unwrap_or("未知")
}

/// 启动看门狗线程。`json` 为真时超时输出单行 JSON。
///
/// 返回的实际上是「已武装」状态：调用方结束时必须 [`disarm`]，否则进程会在
/// 超时点被强制终止（这也是我们想要的兜底）。
pub fn arm(limit: Duration, json: bool) {
    let _ = START.set(Instant::now());
    DONE.store(false, Ordering::SeqCst);
    std::thread::Builder::new()
        .name("ab-watchdog".to_string())
        // 栈给足，避免平台默认栈过小导致线程创建失败
        .stack_size(256 * 1024)
        .spawn(move || {
            let deadline = Instant::now() + limit;
            while Instant::now() < deadline {
                if DONE.load(Ordering::SeqCst) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if DONE.load(Ordering::SeqCst) {
                return;
            }
            let stage = current_stage();
            let elapsed = START.get().map(|s| s.elapsed()).unwrap_or_default();
            if json {
                let payload = serde_json::json!({
                    "ok": false,
                    "error": format!(
                        "命令超时：超过 {}s 仍未完成（卡在阶段「{stage}」）",
                        limit.as_secs()
                    ),
                    "kind": "timeout",
                    "exit_code": 1,
                    "stage": stage,
                    "elapsed_ms": elapsed.as_millis() as u64,
                });
                println!("{payload}");
            } else {
                eprintln!(
                    "错误: 命令超时：超过 {}s 仍未完成（卡在阶段「{stage}」，已运行 {}ms）",
                    limit.as_secs(),
                    elapsed.as_millis()
                );
            }
            // 诊断信息务必先落地，再结束进程。
            use std::io::Write;
            let _ = std::io::stdout().flush();
            let _ = std::io::stderr().flush();
            std::process::exit(1);
        })
        .ok();
}

/// 命令已正常结束：解除武装。
pub fn disarm() {
    DONE.store(true, Ordering::SeqCst);
}
