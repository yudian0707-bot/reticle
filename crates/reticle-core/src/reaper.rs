//! Space TTL 回收：空闲超时的 Space 内核被关掉，profile 目录保留。
//!
//! 背景：PLAN.md 风险表「多进程内存占用 → 空闲 Space 自动回收（可配置 TTL）」。
//! headless Edge/Chrome 单个 Space 空闲常驻 ~500-840 MB，3 个 Space 已逼近 2.5 GB。
//! 回收 = taskkill 整棵进程树 → 删状态文件；`profiles\<name>\` 原样保留，
//! 下次 `open` 自动重启内核。不做 `Browser.close`（见下方 `close_kernel` 的说明）。
//!
//! 扫描器由 `reticle space reap` 常驻进程驱动（每 5 s 一次）；CLI 退出后内核
//! 是独立进程，必须有独立的常驻进程来回收它们。
//!
//! 判定「空闲」：`last_used_at_ms`（每次 open/snapshot/click/… 都会 touch）距今
//! 超过 TTL。正在被另一条 CLI 命令使用的 Space 持有 `spaces\<name>.lock`，
//! reaper 抢不到锁就跳过 —— 不会杀到正在执行的命令脚下的内核。

use std::time::Duration;

use crate::error::{AbError, Result};
use crate::lock::SpaceLock;
use crate::paths;
use crate::proc::pid_alive;
use crate::space::SpaceState;

/// 默认空闲 TTL：10 分钟。验收时用 `RETICLE_TTL_SECS` 覆盖到几十秒量级。
pub const DEFAULT_TTL_SECS: u64 = 600;
/// 扫描间隔：5 s。TTL 是分钟级粗粒度，5 s 的轮询精度足够。
pub const SCAN_INTERVAL: Duration = Duration::from_secs(5);

/// 从环境读 TTL 秒数（`RETICLE_TTL_SECS`）；0 / 非法值 = 回到默认。
/// 不做成 CLI 参数是因为 reaper 是无人值守的常驻进程，配置只在启动环境里给。
pub fn ttl_from_env() -> Duration {
    let secs = std::env::var("RETICLE_TTL_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_TTL_SECS);
    Duration::from_secs(secs)
}

/// 一次扫描的单个 Space 结果（`reap_pass` 返回、`space list`/验收脚本消费）。
#[derive(Debug, Clone)]
pub struct ReapOutcome {
    pub name: String,
    /// idle = 到期回收；skip_locked = 正被别的命令使用；skip_fresh = 还没到 TTL
    pub action: &'static str,
    pub idle_ms: u64,
    pub pid: u32,
}

/// 当前空闲时长（毫秒）。
pub fn idle_ms(state: &SpaceState, now_ms: u64) -> u64 {
    now_ms.saturating_sub(state.last_used_at_ms)
}

/// 单轮扫描：回收所有「空闲超过 ttl 且能拿到 Space 锁」的内核。
///
/// 返回每个候选 Space 的处置结果。只读状态文件、不碰任何不属于 reticle
/// 的进程；拿不到锁的 Space 原样跳过（那边命令正在跑）。
pub fn reap_pass(ttl: Duration) -> Result<Vec<ReapOutcome>> {
    let ttl_ms = ttl.as_millis() as u64;
    let now = paths::now_ms();
    let mut out = Vec::new();

    for state in SpaceState::list_all() {
        let idle = idle_ms(&state, now);
        // attached Space 的浏览器是用户自己的（不是 reticle 拉起的）：永远不回收、不 taskkill，
        // 只报 skip_attached。判定放在 TTL 之前，`space reap --once` 每次都能看到它被跳过。
        if state.is_attached() {
            out.push(ReapOutcome {
                name: state.name.clone(),
                action: "skip_attached",
                idle_ms: idle,
                pid: state.pid,
            });
            continue;
        }
        if idle <= ttl_ms {
            out.push(ReapOutcome {
                name: state.name.clone(),
                action: "skip_fresh",
                idle_ms: idle,
                pid: state.pid,
            });
            continue;
        }
        // 非阻塞抢锁：抢不到 = 有命令正在这个 Space 上干活，跳过。
        let _lock = match SpaceLock::try_acquire(&state.name)? {
            Some(l) => l,
            None => {
                out.push(ReapOutcome {
                    name: state.name.clone(),
                    action: "skip_locked",
                    idle_ms: idle,
                    pid: state.pid,
                });
                continue;
            }
        };
        // 拿到锁后重读状态（可能在等锁间隙被并发改过）；pid 已死 = 上次没清干净
        // 的残留状态文件，只删文件不杀进程。
        let fresh = SpaceState::load(&state.name).unwrap_or(state.clone());
        if fresh.pid == 0 || !pid_alive(fresh.pid) {
            remove_state(&fresh.name);
            out.push(ReapOutcome {
                name: fresh.name.clone(),
                action: "cleanup_stale_state",
                idle_ms: idle,
                pid: fresh.pid,
            });
            continue;
        }
        let closed = close_kernel(&fresh);
        remove_state(&fresh.name);
        out.push(ReapOutcome {
            name: fresh.name.clone(),
            action: if closed { "reaped" } else { "reaped_failed" },
            idle_ms: idle,
            pid: fresh.pid,
        });
    }
    Ok(out)
}

/// 关闭一个内核：taskkill /T /F。
///
/// 为什么不做 `space close` 那样的 `Browser.close` 优雅关闭：reaper 是**纯同步**
/// 的常驻扫描器（main.rs 对 reap 不建 tokio runtime），而 CDP 调用需要 runtime；
/// 在同步上下文里为一次调用嵌套临时 runtime，实测两种姿势都 panic
/// （worker 线程 block_on 嵌套 / "there is no reactor running"）。
/// cookie 安全性不受影响：Space 已空闲 ≥ TTL，最后一次命令结束时 CLI 走的是
/// 正常退出路径；真正依赖优雅刷盘的「space close 保留登录态」仍走自己的优雅路径。
/// taskkill /T 连渲染器一起带走，正好满足「整棵树退出、不漏进程」。
fn close_kernel(state: &SpaceState) -> bool {
    if state.pid == 0 || !pid_alive(state.pid) {
        return false;
    }
    crate::kernel::kill_pid(state.pid);
    for _ in 0..20 {
        if !pid_alive(state.pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn remove_state(name: &str) {
    let path = SpaceState::path_for(name);
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
}

/// 常驻循环：每 [`SCAN_INTERVAL`] 扫一轮，直到进程被杀。
/// `report` 拿到每轮的处置列表（reaper 子命令用它打 JSON 行）。
pub fn run_forever(ttl: Duration, report: impl Fn(&[ReapOutcome])) -> Result<()> {
    paths::ensure_runtime_dirs().map_err(|e| AbError::Other(format!("创建运行目录失败: {e}")))?;
    loop {
        // 心跳：doctor 靠「reaper.heartbeat 5 秒内更新过」判断回收器在线。
        let _ = std::fs::write(
            paths::root_dir().join("reaper.heartbeat"),
            paths::now_ms().to_string(),
        );
        match reap_pass(ttl) {
            Ok(outcomes) => {
                if outcomes
                    .iter()
                    .any(|o| o.action != "skip_fresh" && o.action != "skip_attached")
                {
                    report(&outcomes);
                }
            }
            Err(e) => tracing::warn!(error = %e, "TTL 回收扫描失败，下一轮重试"),
        }
        std::thread::sleep(SCAN_INTERVAL);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 这些测试要改进程级环境变量（`RETICLE_TTL_SECS` / `RETICLE_HOME`），
    /// `lock.rs` 的测试也在改 —— cargo test 默认并行，环境变量没有线程局部性，
    /// 必须用这把进程级闸把「动环境变量的测试」串行化（实测并发挂、单线程过）。
    pub(crate) static ENV_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn ttl_env_parsing() {
        let _gate = ENV_GATE.lock().unwrap_or_else(|e| e.into_inner());
        // 环境变量只在启动时读一次，这里直接测解析分支。
        // 注意：并行测试会互相踩 RETICLE_TTL_SECS，所以只断言默认值与合法值两条路径
        // 在「设置后马上读」的窗口里正确。
        std::env::set_var("RETICLE_TTL_SECS", "30");
        assert_eq!(ttl_from_env().as_secs(), 30);
        std::env::set_var("RETICLE_TTL_SECS", "0");
        assert_eq!(ttl_from_env().as_secs(), DEFAULT_TTL_SECS);
        std::env::set_var("RETICLE_TTL_SECS", "abc");
        assert_eq!(ttl_from_env().as_secs(), DEFAULT_TTL_SECS);
        std::env::remove_var("RETICLE_TTL_SECS");
        assert_eq!(ttl_from_env().as_secs(), DEFAULT_TTL_SECS);
    }

    #[test]
    fn idle_ms_saturates_on_future_timestamp() {
        let mut s = sample_state();
        s.last_used_at_ms = paths::now_ms() + 60_000; // 时钟偏差兜底：不能 panic
        assert_eq!(idle_ms(&s, paths::now_ms()), 0);
        s.last_used_at_ms = paths::now_ms() - 5_000;
        assert!(idle_ms(&s, paths::now_ms()) >= 5_000);
    }

    #[test]
    // 「读 Space 列表」依赖 RETICLE_HOME 指向临时目录，而 cargo test 默认并行；
    // 两个用例共用一个进程环境变量，必须合成一个测试按序跑（见 lock.rs tests 的同款注释）。
    fn reap_pass_dead_state_and_fresh_space() {
        let _gate = ENV_GATE.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("ab-reap-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::env::set_var("RETICLE_HOME", &tmp);

        // 1) pid 已死的残留状态文件：到期 → 清状态文件，不杀进程。
        let mut s = sample_state();
        s.name = "deadspace".into();
        s.pid = 999_999;
        s.last_used_at_ms = paths::now_ms() - 3_600_000;
        s.save().unwrap();

        let out = reap_pass(Duration::from_secs(60)).unwrap();
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].action, "cleanup_stale_state");
        assert!(
            !SpaceState::path_for("deadspace").exists(),
            "残留状态必须被清掉"
        );

        // 2) 没到 TTL 的 Space：不动。
        let mut s2 = sample_state();
        s2.name = "fresh".into();
        s2.pid = 0;
        s2.last_used_at_ms = paths::now_ms();
        s2.save().unwrap();

        let out2 = reap_pass(Duration::from_secs(600)).unwrap();
        assert_eq!(out2.len(), 1, "{out2:?}");
        assert_eq!(out2[0].action, "skip_fresh");
        assert!(
            SpaceState::path_for("fresh").exists(),
            "没到 TTL 不能动状态文件"
        );

        std::env::remove_var("RETICLE_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn sample_state() -> SpaceState {
        SpaceState {
            name: "sample".into(),
            pid: 0,
            port: 9222,
            ws_url: String::new(),
            target_id: None,
            kernel_path: String::new(),
            kernel_kind: "chrome".into(),
            kernel_version: "0".into(),
            user_data_dir: String::new(),
            snapshot_script_id: None,
            next_ref_seed: None,
            snapshot_doc_id: None,
            frame_refs: Default::default(),
            created_at_ms: 0,
            last_used_at_ms: 0,
            mode: SpaceState::MODE_OWNED.to_string(),
            pinned: false,
            attach_source: String::new(),
            attach_auth_key: None,
            tab_group: None,
            tab_group_color: None,
        }
    }

    #[test]
    fn reap_skips_attached_and_never_kills() {
        let _gate = ENV_GATE.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("ab-reap-attached-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::env::set_var("RETICLE_HOME", &tmp);

        // attached Space：即使空闲超时、TTL=0，也只能 skip_attached，而且**不能杀 pid**。
        // 这里把 pid 设成当前测试进程自己：真被 kill 了测试立刻挂，比任何断言都硬。
        let mut s = sample_state();
        s.name = "att".into();
        s.pid = std::process::id();
        s.mode = SpaceState::MODE_ATTACHED.to_string();
        s.pinned = true;
        s.target_id = Some("TAB-1".into());
        s.last_used_at_ms = paths::now_ms().saturating_sub(3_600_000);
        s.save().unwrap();

        let out = reap_pass(Duration::from_secs(1)).unwrap();
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].action, "skip_attached", "{out:?}");
        assert!(pid_alive(std::process::id()), "attached 的 pid 必须活着");
        assert!(
            SpaceState::path_for("att").exists(),
            "attached 的状态文件不能被回收器删掉"
        );

        std::env::remove_var("RETICLE_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
