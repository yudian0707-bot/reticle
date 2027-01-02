//! Obscura 跨 CLI 持久化桥（Auto-Serve）+ 引擎规划 / 回退辅助（0.10.0 Wave 1）。
//!
//! Obscura 每个 CDP WebSocket 连接独占一个 V8 isolate：连接一关，页面就没了。
//! 所以单条 CLI 访问 Obscura Space 时，若本机没有常驻 `reticle serve`，
//! 这里会透明在后台拉起一个（`serve --port 0`，写 serve.json），
//! 让命令走 serve 的 SessionPool 长连接——跨 CLI 进程共享 DOM 与 @ref。

use reticle_core::error::AbError;
use reticle_core::kernel::engine as eng;
use reticle_core::kernel::obscura;
use reticle_core::kernel::EngineChoice;
use reticle_core::space::SpaceState;
use serde_json::Value;
use std::time::Duration;

use super::Ctx;

/// 这个 Space 按当前参数实际会用的引擎（软解析：冲突时不报错，按 Chromium 处理）。
pub(crate) fn planned_engine(ctx: &Ctx) -> EngineChoice {
    let stored = SpaceState::load(&ctx.space)
        .map(|s| s.kernel_kind)
        .filter(|k| !k.is_empty());
    let avail = obscura::available(ctx.launch.obscura_path.as_deref());
    eng::resolve_engine(
        stored.as_deref(),
        ctx.launch.engine,
        ctx.launch.engine_explicit,
        avail,
    )
    .unwrap_or(EngineChoice::Chromium)
}

/// 引擎的对外标签（写进 --json 的 engine 字段）：obscura / chrome / edge。
pub(crate) fn engine_label(ctx: &Ctx, plan: EngineChoice) -> &'static str {
    if plan == EngineChoice::Obscura {
        return "obscura";
    }
    match SpaceState::load(&ctx.space).map(|s| s.kernel_kind) {
        Some(k) if k == "edge" => "edge",
        _ => "chrome",
    }
}

/// 是否需要把引擎字段写进 --json（显式 --engine、或 Space 落在 Obscura 上）。
pub(crate) fn should_annotate(ctx: &Ctx, plan: EngineChoice) -> bool {
    ctx.launch.engine_explicit || plan == EngineChoice::Obscura
}

/// 显式 `--engine auto` 且规划到 Obscura 时才启用「失败回退 Chromium」。
pub(crate) fn auto_fallback_eligible(ctx: &Ctx, plan: EngineChoice) -> bool {
    ctx.launch.engine_explicit
        && ctx.launch.engine == EngineChoice::Auto
        && plan == EngineChoice::Obscura
}

/// 失败是否属于「引擎启动/连接/协议不兼容」类，可回退 Chromium 重试。
pub(crate) fn is_fallback_error(e: &AbError) -> bool {
    // 只把「引擎启动/连接/协议不兼容」当回退条件；Other/Io 可能是业务侧失败
    // （如 evaluate/click 报错），回退重放会令副作用执行两次（遵守「不重放」原则）。
    match e {
        AbError::Kernel(_) | AbError::Cdp(_) => true,
        AbError::Remote { kind, .. } => matches!(*kind, "kernel_unavailable" | "cdp"),
        _ => false,
    }
}

/// 给 JSON stdout 插入 engine / fallback_from 字段（保持单行紧凑格式）。
pub(crate) fn decorate_json(stdout: &str, engine: &str, fallback_from: Option<&str>) -> String {
    let trimmed = stdout.trim();
    let Ok(mut value) = serde_json::from_str::<Value>(trimmed) else {
        return stdout.to_string();
    };
    if let Some(obj) = value.as_object_mut() {
        obj.insert("engine".to_string(), Value::String(engine.to_string()));
        if let Some(from) = fallback_from {
            obj.insert("fallback_from".to_string(), Value::String(from.to_string()));
        }
    }
    let mut text = serde_json::to_string(&value).unwrap_or_else(|_| stdout.to_string());
    text.push('\n');
    text
}

/// 释放一个 Space（供 auto 回退：杀掉 Obscura 进程 + 删 state + 通知 serve 淘汰连接）。
pub(crate) async fn release_space(space: &str) {
    crate::remote::space_close(space).await;
    if let Some(state) = SpaceState::load(space) {
        reticle_core::kernel::kill_pid(state.pid);
        let _ = std::fs::remove_file(SpaceState::path_for(space));
    }
}

/// 没有常驻 serve 时，透明在后台拉起一个（`serve --port 0`，脱离父进程）。
/// 返回 true 表示 3 秒内 discover() 能看到它。
pub(crate) async fn ensure_serve() -> bool {
    if crate::remote::discover().is_some() {
        return true;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["serve", "--port", "0"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0200 | 0x0000_0008 | 0x0100_0000);
    }
    #[cfg(windows)]
    let _shield = reticle_core::kernel::HandleShield::new();
    if cmd.spawn().is_err() {
        return false;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        if crate::remote::discover().is_some() {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
}
