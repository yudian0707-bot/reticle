//! 跨进程审批通道：文件系统上的「待审批请求」目录。
//!
//! 为什么不用本地 socket / HTTP：agent 侧（CLI/MCP）可能是任意用户、任意工作目录，
//! 文件是唯一不需要额外端口、也不会被防火墙挡住的通道。语义：
//!
//! * agent 写 `control/req-<id>.json`（`{id, space, target, reason, created_ms, timeout_ms}`）；
//! * GUI 轮询 `control/`，发现新请求就弹窗；
//! * 人点「拒绝」/「批准」后，GUI 写 `control/ans-<id>.json`（`{id, approved, by, at_ms}`）；
//! * agent 阻塞轮询 `ans-<id>.json`，超时或 GUI 不在线时**默认拒绝**；
//! * 请求文件超过 10 分钟自动清理（崩溃残留不会永久堵塞）。
//!
//! 这里同时给出 agent 侧（[`request_approval`]）与 GUI 侧（[`pending`] / [`answer`]）的 API。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::error::{AbError, Result};
use crate::paths;

/// 请求文件里的一条待审批动作。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub id: String,
    pub space: String,
    pub target: String,
    pub reason: String,
    pub created_ms: u64,
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
}

fn default_timeout() -> u64 {
    60_000
}

/// GUI 写回的答复。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalAnswer {
    pub id: String,
    pub approved: bool,
    pub by: String,
    pub at_ms: u64,
}

/// 控制目录。
pub fn control_dir() -> PathBuf {
    paths::root_dir().join("control")
}

fn request_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("req-{id}.json"))
}

fn answer_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("ans-{id}.json"))
}

/// 生成一个足够唯一的请求 id（进程 + 时间 + 计数）。
fn new_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}-{}-{}", std::process::id(), paths::now_ms(), seq)
}

/// GUI 是否在线：向控制目录写一个心跳文件，5 秒内更新过就算在线。
pub fn gui_online(dir: &Path) -> bool {
    let beat = dir.join("gui.heartbeat");
    let Ok(meta) = std::fs::metadata(&beat) else {
        return false;
    };
    let Ok(modified) = meta.modified() else {
        return false;
    };
    modified
        .elapsed()
        .map(|d| d < Duration::from_secs(5))
        .unwrap_or(false)
}

/// agent 侧：登记一个待审批动作并阻塞等待结果。
///
/// * GUI 不在线 → 立刻拒绝（错误码 5，`kind=blocked`），不浪费 agent 的超时预算；
/// * 超时 → 拒绝（PLAN 的「超时默认拒绝」）。
pub async fn request_approval(
    space: &str,
    target: &str,
    reason: &str,
    timeout: Duration,
) -> Result<()> {
    let dir = control_dir();
    paths::ensure_dir(&dir)?;
    if !gui_online(&dir) {
        return Err(AbError::Policy(format!(
            "{target}（{reason}）：GUI 不在线，危险动作默认拒绝；确认执行请用 --approve"
        )));
    }

    let id = new_id();
    let request = ApprovalRequest {
        id: id.clone(),
        space: space.to_string(),
        target: target.to_string(),
        reason: reason.to_string(),
        created_ms: paths::now_ms(),
        timeout_ms: timeout.as_millis() as u64,
    };
    let req_path = request_path(&dir, &id);
    let tmp = req_path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&request)?)?;
    std::fs::rename(&tmp, &req_path)?;

    let ans_path = answer_path(&dir, &id);
    let started = Instant::now();
    loop {
        if let Ok(text) = std::fs::read_to_string(&ans_path) {
            if let Ok(answer) = serde_json::from_str::<ApprovalAnswer>(&text) {
                let _ = std::fs::remove_file(&ans_path);
                let _ = std::fs::remove_file(&req_path);
                if answer.approved {
                    return Ok(());
                }
                return Err(AbError::Policy(format!(
                    "{target}（{reason}）：人工审批拒绝（by {}）",
                    answer.by
                )));
            }
        }
        if started.elapsed() >= timeout {
            let _ = std::fs::remove_file(&req_path);
            return Err(AbError::Policy(format!(
                "{target}（{reason}）：等待人工审批超时（{}s，默认拒绝）",
                timeout.as_secs()
            )));
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

/// GUI 侧：列出未答复的请求，并顺手清理超过 10 分钟的残留。
pub fn pending(dir: &Path) -> Vec<ApprovalRequest> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    let now = paths::now_ms();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = match path.file_name().and_then(|n| n.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };
        if !name.starts_with("req-") || !name.ends_with(".json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(request) = serde_json::from_str::<ApprovalRequest>(&text) else {
            continue;
        };
        if now.saturating_sub(request.created_ms) > 10 * 60 * 1000 {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        if answer_path(dir, &request.id).exists() {
            continue;
        }
        out.push(request);
    }
    out.sort_by_key(|r| r.created_ms);
    out
}

/// GUI 侧：写答复。`approved=false` 也要写，agent 才能立刻返回而不是等到超时。
pub fn answer(dir: &Path, request: &ApprovalRequest, approved: bool, by: &str) -> Result<()> {
    let reply = ApprovalAnswer {
        id: request.id.clone(),
        approved,
        by: by.to_string(),
        at_ms: paths::now_ms(),
    };
    let path = answer_path(dir, &request.id);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&reply)?)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// GUI 侧：刷新心跳（每 2 秒调用一次）。
pub fn heartbeat(dir: &Path) -> Result<()> {
    paths::ensure_dir(dir)?;
    std::fs::write(
        dir.join("gui.heartbeat"),
        json!({"at_ms": paths::now_ms()}).to_string(),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_then_answer_roundtrip() {
        let dir = std::env::temp_dir().join(format!("ab-control-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let request = ApprovalRequest {
            id: "t-1".to_string(),
            space: "demo".to_string(),
            target: "button#pay".to_string(),
            reason: "付款/删除类操作".to_string(),
            created_ms: paths::now_ms(),
            timeout_ms: 1000,
        };
        std::fs::write(
            request_path(&dir, &request.id),
            serde_json::to_string(&request).unwrap(),
        )
        .unwrap();

        let list = pending(&dir);
        assert_eq!(list.len(), 1);
        answer(&dir, &list[0], false, "unit").unwrap();
        assert!(pending(&dir).is_empty(), "答复后不应再出现在待办里");

        let text = std::fs::read_to_string(answer_path(&dir, "t-1")).unwrap();
        let reply: ApprovalAnswer = serde_json::from_str(&text).unwrap();
        assert!(!reply.approved);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn heartbeat_marks_gui_online() {
        let dir = std::env::temp_dir().join(format!("ab-control-hb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!gui_online(&dir));
        heartbeat(&dir).unwrap();
        assert!(gui_online(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
