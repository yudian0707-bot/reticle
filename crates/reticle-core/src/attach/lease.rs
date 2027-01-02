//! attach 的 auth token 缓存与 `--pin-tab` 标签页租约（从 attach.rs 拆出）。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{AbError, Result};
use crate::paths;
use crate::space::SpaceState;

use super::discover::parse_ws_host_port;

// ---------------------------------------------------------------------------
// auth token 缓存（Chrome 144+ 的 X-DevTools-Auth-Token）
// ---------------------------------------------------------------------------

fn tokens_path() -> PathBuf {
    paths::root_dir().join("attach-tokens.json")
}

fn normalize_key(key: &str) -> String {
    key.trim()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

/// token 缓存的 key：能知道 user-data-dir 就用它，否则退回 `host:port`。
pub fn token_key(user_data_dir: Option<&Path>, ws_url: &str) -> String {
    if let Some(dir) = user_data_dir {
        return normalize_key(&dir.display().to_string());
    }
    match parse_ws_host_port(ws_url) {
        Ok((host_port, _)) => normalize_key(&host_port),
        Err(_) => normalize_key(ws_url),
    }
}

fn read_token_map() -> serde_json::Map<String, Value> {
    std::fs::read_to_string(tokens_path())
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

/// 读缓存的 auth token（没有/文件坏 → None）。
pub fn load_token(key: &str) -> Option<String> {
    let map = read_token_map();
    map.get(&normalize_key(key))
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|t| !t.is_empty())
}

/// 写入/轮换 auth token（先写临时文件再改名）。
pub fn save_token(key: &str, token: &str) {
    let mut map = read_token_map();
    map.insert(normalize_key(key), Value::String(token.to_string()));
    let path = tokens_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if let Ok(text) = serde_json::to_string_pretty(&Value::Object(map)) {
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

/// 删除缓存的 auth token（token 失效 / 被 403 拒绝时）。
pub fn clear_token(key: &str) {
    let mut map = read_token_map();
    if map.remove(&normalize_key(key)).is_some() {
        let path = tokens_path();
        let tmp = path.with_extension("json.tmp");
        if let Ok(text) = serde_json::to_string_pretty(&Value::Object(map)) {
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 标签页租约（--pin-tab）：一个标签页同一时间只让一个 attached Space 钉住
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TabLock {
    space: String,
    target_id: String,
    pinned_at_ms: u64,
}

fn tab_locks_dir() -> PathBuf {
    paths::spaces_dir().join(".tab-locks")
}

fn tab_lock_path(target_id: &str) -> PathBuf {
    tab_locks_dir().join(format!("{}.json", paths::sanitize(target_id)))
}

fn read_tab_lock(target_id: &str) -> Option<TabLock> {
    let text = std::fs::read_to_string(tab_lock_path(target_id)).ok()?;
    serde_json::from_str::<TabLock>(&text).ok()
}

fn tab_lock_live(lock: &TabLock) -> bool {
    match SpaceState::load(&lock.space) {
        Some(st) => {
            st.is_attached()
                && st.pinned
                && st.target_id.as_deref() == Some(lock.target_id.as_str())
        }
        None => false,
    }
}

/// 尝试钉住一个标签页。被别的 attached Space 钉着 → `tab_locked`。
pub fn acquire_tab_lock(target_id: &str, space: &str) -> Result<()> {
    if let Some(lock) = read_tab_lock(target_id) {
        if lock.space != space && tab_lock_live(&lock) {
            return Err(AbError::TabLocked(format!(
                "标签页 `{target_id}` 已被 Space `{}` 用 --pin-tab 占用：先 `reticle space close {}` 释放，\
                 或换一个标签页（`reticle connect <target> --pin-tab <序号>`）",
                lock.space, lock.space
            )));
        }
    }
    let _ = std::fs::create_dir_all(tab_locks_dir());
    let lock = TabLock {
        space: space.to_string(),
        target_id: target_id.to_string(),
        pinned_at_ms: paths::now_ms(),
    };
    let path = tab_lock_path(target_id);
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(&lock)?;
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// 检查某个标签页是否正被**别的**活 Space 钉住（open 路径的兜底校验）。
pub fn check_tab_lock(target_id: &str, space: &str) -> Result<()> {
    if let Some(lock) = read_tab_lock(target_id) {
        if lock.space != space && tab_lock_live(&lock) {
            return Err(AbError::TabLocked(format!(
                "标签页 `{target_id}` 已被 Space `{}` 用 --pin-tab 占用：先 `reticle space close {}` 释放",
                lock.space, lock.space
            )));
        }
    }
    Ok(())
}

/// 释放某个 Space 持有的全部标签页租约（`space close` / 重钉其它 tab 时）。
pub fn release_tab_locks(space: &str) {
    let dir = tab_locks_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(lock) = serde_json::from_str::<TabLock>(&text) {
                if lock.space == space {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
}

/// 释放某一个 target 上属于该 Space 的租约。
pub fn release_tab_lock(target_id: &str, space: &str) {
    if let Some(lock) = read_tab_lock(target_id) {
        if lock.space == space {
            let _ = std::fs::remove_file(tab_lock_path(target_id));
        }
    }
}
