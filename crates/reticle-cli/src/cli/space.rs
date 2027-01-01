//! `cli` 的 space 命令组（0.7.0 拆分）。

use super::*;

pub(crate) async fn space_new(ctx: &Ctx, name: &str, copy_from: Option<&str>) -> Result<u8> {
    if paths::sanitize(name) != name {
        return Err(AbError::BadArg(format!(
            "Space 名只能包含 [A-Za-z0-9_-]，收到: {name}"
        )));
    }
    let existing = SpaceState::load(name);
    let already_running = existing
        .as_ref()
        .map(|s| s.pid != 0 && reticle_core::proc::pid_alive(s.pid))
        .unwrap_or(false);

    if let Some(src) = copy_from {
        if paths::sanitize(src) != src {
            return Err(AbError::BadArg(format!("源 Space 名非法: {src}")));
        }
        let src_state = SpaceState::load(src)
            .ok_or_else(|| AbError::BadArg(format!("源 Space `{src}` 不存在")))?;
        if src_state.pid != 0 && reticle_core::proc::pid_alive(src_state.pid) {
            return Err(AbError::BadArg(format!(
                "源 Space `{src}` 还在运行：先 `space close {src}` 再复制（运行中的 profile 不一致）"
            )));
        }
        let dest = paths::profile_dir_for(name);
        if dest.exists() {
            let non_empty = std::fs::read_dir(&dest)
                .map(|mut d| d.next().is_some())
                .unwrap_or(false);
            if non_empty {
                return Err(AbError::BadArg(format!(
                    "目标 profile {} 非空；复制前先 `space close {name} --purge`",
                    dest.display()
                )));
            }
        }
        copy_dir_recursive(&paths::profile_dir_for(src), &dest)?;
    }

    let session = Session::open(name, &ctx.launch).await?;
    let state = &session.state;
    ctx.emit(
        json!({
            "ok": true,
            "created": !already_running,
            "space": state.name,
            "mode": state.mode,
            "attached": state.is_attached(),
            "pid": state.pid,
            "port": state.port,
            "ws_url": state.ws_url,
            "kernel": state.kernel_kind,
            "version": state.kernel_version,
            "profile": state.user_data_dir,
            "reused": session.kernel.reused,
        }),
        format!(
            "Space `{}`{} pid={} port={} 内核={} {}{} profile={}",
            state.name,
            if already_running {
                "（已在运行）"
            } else {
                " 已就绪"
            },
            state.pid,
            state.port,
            state.kernel_kind,
            state.kernel_version,
            if state.is_attached() {
                " (attached 接管)"
            } else {
                ""
            },
            state.user_data_dir
        ),
    );
    Ok(0)
}

pub(crate) async fn space_list(ctx: &Ctx) -> Result<u8> {
    let states = SpaceState::list_all();
    let now = paths::now_ms();
    let mut rows = Vec::new();
    for state in states {
        let alive = if state.ws_url.is_empty() {
            state.pid != 0 && reticle_core::proc::pid_alive(state.pid)
        } else {
            reticle_core::kernel::is_alive(state.port, &state.ws_url).await
        };
        let tabs = if alive && !state.ws_url.is_empty() {
            let probe = async {
                let client =
                    reticle_core::attach::probe_client(&state, Duration::from_secs(3)).await?;
                client.page_count().await.ok()
            };
            tokio::time::timeout(Duration::from_secs(5), probe)
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        let uptime_ms = now.saturating_sub(state.created_at_ms);
        let idle = reticle_core::reaper::idle_ms(&state, now);
        rows.push(json!({
            "name": state.name,
            "mode": state.mode,
            "attached": state.is_attached(),
            "pinned": state.pinned,
            "pid": state.pid,
            "port": state.port,
            "alive": alive,
            "tabs": tabs,
            "uptime_ms": uptime_ms,
            "uptime": human_uptime(uptime_ms),
            "idle_ms": idle,
            "idle": human_uptime(idle),
            "kernel": state.kernel_kind.clone(),
            "engine": state.kernel_kind,
            "version": state.kernel_version,
            "profile": state.user_data_dir,
        }));
    }

    if ctx.json {
        ctx.emit_json(&json!({"ok": true, "count": rows.len(), "spaces": rows}));
        return Ok(0);
    }
    let st = Style::detect();
    println!(
        "{}  {}",
        st.bold(&st.accent("SPACES")),
        st.muted(&format!(
            "{} 个 · {}",
            rows.len(),
            paths::root_dir().display()
        ))
    );
    println!("{}", st.hr(78));
    println!(
        "{} {} {} {} {} {} {}  {}",
        st.muted(&st.pad("NAME", 16)),
        st.muted(&st.pad("MODE", 8)),
        st.muted(&st.pad("ENGINE", 9)),
        st.muted(&st.pad_left("PID", 7)),
        st.muted(&st.pad_left("PORT", 6)),
        st.muted(&st.pad_left("TABS", 4)),
        st.muted(&st.pad_left("UPTIME", 9)),
        st.muted("FLAGS")
    );
    for row in &rows {
        let alive = row["alive"].as_bool().unwrap_or(false);
        let name = row["name"].as_str().unwrap_or("?");
        let name = if alive {
            st.pad(name, 16)
        } else {
            st.muted(&st.pad(name, 16))
        };
        let tabs = row["tabs"]
            .as_u64()
            .map(|v| v.to_string())
            .unwrap_or_else(|| "-".to_string());
        let mut flags: Vec<String> = Vec::new();
        if row["attached"].as_bool().unwrap_or(false) {
            flags.push(st.accent("attached"));
        }
        if row["pinned"].as_bool().unwrap_or(false) {
            flags.push(st.accent("pinned"));
        }
        if !alive {
            flags.push(st.danger("dead"));
        }
        println!(
            "{} {} {} {} {} {} {}  {}",
            name,
            st.pad(row["mode"].as_str().unwrap_or("?"), 8),
            st.pad(row["engine"].as_str().unwrap_or("?"), 9),
            st.pad_left(&row["pid"].as_u64().unwrap_or(0).to_string(), 7),
            st.pad_left(&row["port"].as_u64().unwrap_or(0).to_string(), 6),
            st.pad_left(&tabs, 4),
            st.pad_left(row["uptime"].as_str().unwrap_or("-"), 9),
            flags.join(" ")
        );
    }
    Ok(0)
}

/// TTL 回收器：`--once` 单轮扫描（验收断言用），缺省常驻（每 [`reticle_core::reaper::SCAN_INTERVAL`] 一轮）。
/// 是常驻服务，main.rs 已把它列进看门狗豁免名单。
pub(crate) fn space_reap(once: bool, json: bool) -> Result<u8> {
    let ttl = reticle_core::reaper::ttl_from_env();
    if once {
        // --once 是给验收/排查用的：这一轮每个 Space 的处置都要可见（skip_* 也是证据）。
        let outcomes = reticle_core::reaper::reap_pass(ttl)?;
        print_reap_outcomes(&outcomes, true, json);
        return Ok(0);
    }
    let started = std::time::Instant::now();
    if !json {
        println!(
            "reticle space reap · TTL={}s · 扫描间隔={}s · 数据目录 {}",
            ttl.as_secs(),
            reticle_core::reaper::SCAN_INTERVAL.as_secs(),
            paths::root_dir().display()
        );
    }
    reticle_core::reaper::run_forever(ttl, |outcomes| {
        // 常驻模式只展开真的处理掉的项（skip_* 是正常无操作，不刷屏也不污染 JSONL）
        print_reap_outcomes(outcomes, false, json);
    })?;
    tracing::debug!(elapsed = ?started.elapsed(), "reaper 退出");
    Ok(0)
}

/// 打印一轮处置结果：只报 `reaped*` / `cleanup_stale_state`（skip_* 属于正常无操作，
/// 常驻模式下打出来只会刷屏；`--once` 模式由调用方决定要不要全部展开）。
pub(crate) fn print_reap_outcomes(
    outcomes: &[reticle_core::reaper::ReapOutcome],
    show_all: bool,
    json: bool,
) {
    let rows: Vec<&reticle_core::reaper::ReapOutcome> = outcomes
        .iter()
        .filter(|o| {
            show_all
                || (o.action != "skip_fresh"
                    && o.action != "skip_locked"
                    && o.action != "skip_attached")
        })
        .collect();
    if json {
        // --json：一行一个对象（JSONL），给脚本/验收解析。
        for o in rows {
            println!(
                "{{\"reap\":\"{}\",\"space\":\"{}\",\"pid\":{},\"idle_ms\":{}}}",
                o.action, o.name, o.pid, o.idle_ms
            );
        }
        return;
    }
    // 默认：可读表格（0.6.0）。
    if rows.is_empty() {
        println!("（没有 Space 需要处理）");
        return;
    }
    println!(
        "{:<22} {:<24} {:>8} {:>10}",
        "ACTION", "SPACE", "PID", "IDLE_MS"
    );
    for o in rows {
        println!(
            "{:<22} {:<24} {:>8} {:>10}",
            o.action, o.name, o.pid, o.idle_ms
        );
    }
}

pub(crate) async fn space_close(name: &str, purge: bool, json: bool) -> Result<u8> {
    // 先让常驻 serve 放掉这条 CDP 长连接（尽力而为；serve 不在也无所谓）。
    crate::remote::space_close(name).await;
    if paths::sanitize(name) != name {
        return Err(AbError::BadArg(format!("Space 名非法: {name}")));
    }
    let state = SpaceState::load(name);
    if let Some(st) = &state {
        // attached Space：只断开接管，**绝不** Browser.close / taskkill（那是用户自己的浏览器）。
        if st.is_attached() {
            if purge {
                return Err(AbError::BadArg(format!(
                    "Space `{name}` 是接管模式（attached）：没有属于 reticle 的 profile，--purge 不适用（不会删用户浏览器的数据）"
                )));
            }
            let state_path = SpaceState::path_for(name);
            let removed = std::fs::remove_file(&state_path).is_ok();
            reticle_core::attach::release_tab_locks(name);
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "ok": true, "space": name, "mode": "attached",
                        "detached": true, "browser_killed": false, "state_removed": removed
                    })
                );
            } else {
                println!(
                    "Space `{name}` 已断开接管（attached；浏览器保持运行{}）",
                    if removed {
                        ""
                    } else {
                        "；状态文件已不在"
                    }
                );
            }
            return Ok(0);
        }
    }
    if state.is_none() && !purge {
        return Err(AbError::BadArg(format!(
            "Space `{name}` 不存在（没有状态文件）"
        )));
    }

    let pid = state.as_ref().map(|s| s.pid).unwrap_or(0);
    let ws_url = state.as_ref().map(|s| s.ws_url.clone()).unwrap_or_default();
    let mut killed = false;
    let mut graceful = false;
    if pid != 0 && reticle_core::proc::pid_alive(pid) {
        // 先请浏览器自己退出（`Browser.close`）：taskkill /F 会让 Chromium 来不及把
        // cookie / session 刷进 SQLite，登录态会在下次启动时丢 —— Plan B 的持久化就靠它。
        graceful = request_browser_close(&ws_url).await;
        if graceful {
            for _ in 0..50 {
                if !reticle_core::proc::pid_alive(pid) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
    if pid != 0 && reticle_core::proc::pid_alive(pid) {
        reticle_core::kernel::kill_pid(pid);
        killed = true;
        // taskkill /T /F 之后通常 <1s 退干净；给 2s 让 pid 真的消失，报告不说假话。
        for _ in 0..20 {
            if !reticle_core::proc::pid_alive(pid) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let alive_after = pid != 0 && reticle_core::proc::pid_alive(pid);

    let state_path = SpaceState::path_for(name);
    let state_removed = if state_path.exists() {
        std::fs::remove_file(&state_path).is_ok()
    } else {
        false
    };
    if !state_removed && state_path.exists() {
        eprintln!("⚠️ 删不掉状态文件: {}", state_path.display());
    }

    let profile = paths::profile_dir_for(name);
    let mut purged = false;
    if purge && profile.exists() {
        std::fs::remove_dir_all(&profile)
            .map_err(|e| AbError::other(format!("删除 profile 失败: {e}")))?;
        purged = true;
    }

    let human = format!(
        "Space `{name}` 已关闭（pid={pid}{}{}）{}",
        if graceful { " 优雅退出" } else { "" },
        if killed { " 已 taskkill" } else { "" },
        if purged {
            " · profile 已删除"
        } else {
            " · profile 保留"
        }
    );
    if json {
        println!(
            "{}",
            serde_json::json!({
                "ok": !alive_after,
                "space": name,
                "mode": "owned",
                "pid": pid,
                "graceful": graceful,
                "killed": killed,
                "alive_after": alive_after,
                "purged": purged,
                "state_removed": state_removed
            })
        );
    } else {
        println!(
            "{}",
            if alive_after {
                format!("{human}\n⚠️ pid {pid} 仍未退出")
            } else {
                human
            }
        );
    }
    Ok(if alive_after { 1 } else { 0 })
}
