use super::Policy;
use super::*;
use crate::error::{AbError, Result};
use crate::snapshot::{self, Scope};
use crate::space::Session;
use crate::stability;
use serde_json::{json, Value};

pub(crate) async fn exec_open(
    session: &mut Session,
    space: &str,
    policy: &Policy,
    raw_url: &str,
    op_trackers: bool,
) -> Result<Reply> {
    let target = crate::url::normalise(raw_url);
    policy.check_url(&target)?;
    let private_on = policy.block_private_network;
    if private_on {
        // 导航前预检：scheme（仅 http/https + about:blank）+ 字面 IP / 主机黑名单 + DNS 全地址复核。
        crate::net::ssrf::check_url(&target).await?;
    }
    let trackers_on = policy.block_trackers || op_trackers;
    // 拦截列表：开启 → 灌入规则；关闭 → 显式清空（同 Space 上次开启的残留不污染本次）。
    let _ = session
        .client
        .page_call("Network.enable", Value::Null)
        .await;
    let urls = if trackers_on {
        crate::net::trackers::rules_json()
    } else {
        json!([])
    };
    if trackers_on {
        // 开启时失败必须报错（不能吞掉后仍宣称 block_trackers:true）。
        session
            .client
            .page_call("Network.setBlockedURLs", json!({ "urls": urls }))
            .await
            .map_err(|e| AbError::Cdp(format!("Network.setBlockedURLs 失败: {e}")))?;
    } else {
        let _ = session
            .client
            .page_call("Network.setBlockedURLs", json!({ "urls": urls }))
            .await;
    }
    let before = page_ids(&session.client).await;
    session.client.navigate(&target).await?;
    let settle = stability::wait(&session.client, stability::SettleOptions::open()).await;
    let notices = stability::notices(&session.client)
        .await
        .unwrap_or_default();
    let title = session.client.current_title().await.unwrap_or_default();
    let final_url = session.client.current_url().await.unwrap_or_default();
    if private_on {
        // 导航后复核：外网 302 跳进 127.0.0.1 / 169.254.169.254 一律按策略错误拒绝。
        crate::net::ssrf::check_url(&final_url)
            .await
            .map_err(|e| AbError::Policy(format!("{e}（导航落点复核）")))?;
    }
    session.touch()?;

    let kernel = json!({
        "pid": session.kernel.pid,
        "port": session.kernel.port,
        "version": session.kernel.version,
        "reused": session.kernel.reused,
    });
    let messages = notices.messages();
    let mut human = format!(
        "已打开: {final_url}\n标题: {}\n内核: pid={} port={} v{}{}\n页面: {}",
        if title.is_empty() { "(空)" } else { &title },
        session.kernel.pid,
        session.kernel.port,
        session.kernel.version,
        if session.kernel.reused {
            " (复用)"
        } else {
            " (新启动)"
        },
        settle.describe()
    );
    let new_tabs = new_tabs_json(&session.client, &before).await;
    let ready_timed_out = session.client.ready_timed_out();
    for msg in &messages {
        human.push_str(&format!("\n注意: {msg}"));
    }
    if ready_timed_out {
        human.push_str("\n注意: 页面 readyState 等待超时（ready_timed_out），内容可能仍在加载");
    }
    let mut value = json!({
        "ok": true,
        "space": space,
        "url": final_url,
        "title": title,
        "kernel": kernel,
        "settle": settle.to_json(),
        "notices": notices.to_json(),
        "ready_timed_out": ready_timed_out,
        "new_tabs": new_tabs,
    });
    if trackers_on {
        // 仅在开启时附加（默认输出 100% 不变）。
        value["block_trackers"] = json!(true);
    }
    if private_on {
        value["block_private_network"] = json!(true);
    }
    Ok(Reply {
        json: value,
        human,
        raw: None,
    })
}

pub(crate) async fn exec_snapshot(
    session: &mut Session,
    space: &str,
    format: &str,
    opts: snapshot::Options,
) -> Result<Reply> {
    let _ = space;
    match format.to_ascii_lowercase().as_str() {
        "json" | "text" => {}
        other => {
            return Err(AbError::BadArg(format!(
                "--format 只支持 text 或 json，收到: {other}"
            )))
        }
    }
    let mut opts = opts;
    if opts.root.is_some() && opts.expect_doc.is_none() {
        opts.expect_doc = session.state.snapshot_doc_id.clone();
    }
    let diff = opts.diff;
    session.ensure_snapshot().await?;
    let settle = stability::wait(&session.client, stability::SettleOptions::snapshot()).await;
    let mut snap = snapshot::capture(&session.client, opts).await?;
    attach_settle(&mut snap.stats, &settle);
    session.remember_snapshot_doc(&snap.doc_id);
    session.remember_frame_refs(&snap.frame_refs);
    session.touch()?;

    let mut raw = if diff {
        Some(render_diff(&snap))
    } else {
        Some(snap.to_text())
    };
    // WebMCP 公告：页面注册了工具就在快照末尾加一行（没有就不加）。
    if let Some(text) = raw.as_mut() {
        if let Some(line) = crate::webmcp::hint_session(session).await {
            text.push('\n');
            text.push_str(&line);
        }
    }
    Ok(Reply {
        json: snap.to_json(),
        human: String::new(),
        raw,
    })
}

/// 动作后的差分（`--diff`）。
pub(crate) async fn exec_diff(session: &mut Session, space: &str) -> Result<Reply> {
    session.ensure_snapshot().await?;
    let snap = snapshot::capture(
        &session.client,
        snapshot::Options {
            scope: Scope::Page,
            diff: true,
            ..Default::default()
        },
    )
    .await?;
    session.remember_snapshot_doc(&snap.doc_id);
    session.remember_frame_refs(&snap.frame_refs);
    Ok(Reply {
        json: json!({
            "ok": true,
            "space": space,
            "unchanged": snap.unchanged(),
            "diff": snap.diff,
            "diff_text": snap.diff_text,
            "url": snap.url,
        }),
        human: String::new(),
        raw: Some(render_diff(&snap)),
    })
}

pub(crate) async fn exec_tabs(session: &mut Session, space: &str) -> Result<Reply> {
    let current = session.client.target_id().to_string();
    let targets = session.client.list_targets().await?;
    session.touch()?;
    let tabs: Vec<Value> = targets
        .iter()
        .filter(|t| t.kind == "page")
        .map(|t| {
            json!({
                "id": t.target_id,
                "url": t.url,
                "title": t.title,
                "current": t.target_id == current,
            })
        })
        .collect();
    let value = json!({"ok": true, "space": space, "count": tabs.len(), "tabs": tabs});
    let mut human = format!(
        "Space `{space}` 共 {} 个标签页",
        value["count"].as_u64().unwrap_or(0)
    );
    if let Some(tabs) = value["tabs"].as_array() {
        for tab in tabs {
            human.push_str(&format!(
                "\n{} {:<44} {}",
                if tab["current"].as_bool().unwrap_or(false) {
                    "*"
                } else {
                    " "
                },
                tab["title"].as_str().unwrap_or(""),
                tab["url"].as_str().unwrap_or("")
            ));
        }
    }
    Ok(Reply {
        json: value,
        human,
        raw: None,
    })
}
