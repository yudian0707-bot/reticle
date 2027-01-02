//! `cmd` 的 tab 部分（0.7.0 拆分）。

use super::*;

/// 当前所有 page target 的 id（顺序 = CDP 返回顺序，用于 `new_tabs` 差集）。
pub(crate) async fn page_ids(client: &CdpClient) -> Vec<String> {
    client
        .list_targets()
        .await
        .map(|targets| {
            targets
                .into_iter()
                .filter(|t| t.kind == "page")
                .map(|t| t.target_id)
                .collect()
        })
        .unwrap_or_default()
}

/// `click` / `open` 之后新出现的 page target（`target="_blank"` 等）。
/// 只提示、不自动切走——切换由 agent 显式 `tab switch` 决定，保持确定性。
pub(crate) async fn new_tabs_json(client: &CdpClient, before: &[String]) -> Vec<Value> {
    let after = client.list_targets().await.unwrap_or_default();
    after
        .into_iter()
        .filter(|t| t.kind == "page" && !before.iter().any(|id| id == &t.target_id))
        .map(|t| json!({"id": t.target_id, "url": t.url, "title": t.title}))
        .collect()
}

/// 把当前会话切到另一个标签页：重新 attach（同一条 WS），并让状态文件指向它。
pub(crate) async fn switch_to(session: &mut Session, target_id: &str) -> Result<()> {
    let mut client = session.client.clone();
    client.attach_page_ex(Some(target_id), false).await?;
    session.client = client;
    session.state.target_id = Some(target_id.to_string());
    // 新标签页 = 新文档：旧 doc_id / frame 表 / 注入脚本 id 一律作废。
    session.state.snapshot_doc_id = None;
    session.state.snapshot_script_id = None;
    session.state.frame_refs.clear();
    session.touch()?;
    Ok(())
}

/// 解析 `tab switch` 的目标：1-based 序号 / targetId（可前缀）/ url 或标题片段。
pub(crate) async fn resolve_tab(session: &Session, want: &str) -> Result<String> {
    let want = want.trim();
    if want.is_empty() {
        return Err(AbError::BadArg("tab 目标不能为空".to_string()));
    }
    let pages: Vec<_> = session
        .client
        .list_targets()
        .await?
        .into_iter()
        .filter(|t| t.kind == "page")
        .collect();
    if let Ok(idx) = want.parse::<usize>() {
        if idx >= 1 && idx <= pages.len() {
            return Ok(pages[idx - 1].target_id.clone());
        }
        return Err(AbError::BadArg(format!(
            "tab 序号 {idx} 越界（共 {} 个标签页，序号从 1 开始）",
            pages.len()
        )));
    }
    if let Some(t) = pages.iter().find(|t| t.target_id == want) {
        return Ok(t.target_id.clone());
    }
    if let Some(t) = pages.iter().find(|t| t.target_id.starts_with(want)) {
        return Ok(t.target_id.clone());
    }
    if let Some(t) = pages
        .iter()
        .find(|t| t.url.contains(want) || t.title.contains(want))
    {
        return Ok(t.target_id.clone());
    }
    Err(AbError::BadArg(format!(
        "没有匹配的标签页: {want}（用 `tab list` 看看有哪些）"
    )))
}

/// `tab` 的统一返回体：动作 + 当前标签页 + 全部 page target。
pub(crate) async fn tab_reply(
    session: &mut Session,
    space: &str,
    action: &str,
    target: Option<String>,
) -> Result<Reply> {
    session.touch()?;
    let current = session.client.target_id().to_string();
    let targets = session.client.list_targets().await.unwrap_or_default();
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
    let human = format!("tab {action}: 当前 {current}（共 {} 个标签页）", tabs.len());
    Ok(Reply {
        json: json!({
            "ok": true,
            "space": space,
            "action": action,
            "target": target,
            "current": current,
            "count": tabs.len(),
            "tabs": tabs,
        }),
        human,
        raw: None,
    })
}

/// `tab list|new|switch|close`（0.6.0）。
pub(crate) async fn exec_tab(
    session: &mut Session,
    space: &str,
    policy: &Policy,
    action: &str,
    target: Option<&str>,
    url: Option<&str>,
) -> Result<Reply> {
    match action.trim().to_ascii_lowercase().as_str() {
        "" | "list" => exec_tabs(session, space).await,
        "new" => {
            if session.state.is_attached()
                && (session.state.pinned || session.state.tab_group.is_some())
            {
                return Err(AbError::Policy(
                    "当前 attached Space 已钉住专属标签页（--pin-tab / --tab-group），拒绝 `tab new` 另开标签页；如需换页请重新 `reticle connect`".to_string(),
                ));
            }
            // `reticle tab new https://…` 的位置参数会落到 `target`（action/target/url 三连），
            // 以及 MCP/script 里的 `tab new` 也可能只给 target —— 统一兜底。
            let want = url.or(target).map(crate::url::normalise);
            if let Some(target) = want.as_deref().filter(|u| *u != "about:blank") {
                policy.check_url(target)?;
                if policy.block_private_network {
                    crate::net::ssrf::check_url(target).await?;
                }
            }
            let id = session
                .client
                .create_target(want.as_deref().unwrap_or("about:blank"))
                .await?;
            switch_to(session, &id).await?;
            // `Target.createTarget` 刚返回时地址栏可能还是 about:blank；显式导航兜底，
            // 保证 `tab new <url>` 返回时页面已经在目标地址上。
            if let Some(target) = want.as_deref().filter(|u| *u != "about:blank") {
                let current = session.client.current_url().await.unwrap_or_default();
                if current != target {
                    session.client.navigate(target).await?;
                }
                let landed = session.client.current_url().await.unwrap_or_default();
                if !landed.is_empty() && landed != "about:blank" {
                    if let Err(err) = policy.check_url(&landed) {
                        let _ = session.client.navigate("about:blank").await;
                        return Err(err);
                    }
                    if policy.block_private_network {
                        if let Err(err) = crate::net::ssrf::check_url(&landed).await {
                            let _ = session.client.navigate("about:blank").await;
                            return Err(err);
                        }
                    }
                }
            }
            tab_reply(session, space, "new", Some(id)).await
        }
        "switch" => {
            let want = target.ok_or_else(|| {
                AbError::BadArg("tab switch 需要 <序号|targetId|url片段>".to_string())
            })?;
            let id = resolve_tab(session, want).await?;
            // 隔离边界：attached + pinned / --tab-group 钉住了专属标签页，禁止悄悄切到用户的其他标签页。
            if session.state.is_attached()
                && (session.state.pinned || session.state.tab_group.is_some())
                && id != session.client.target_id()
            {
                return Err(AbError::Policy(
                    "当前 attached Space 已钉住专属标签页（--pin-tab / --tab-group），拒绝 `tab switch` 切离；如需换页请重新 `reticle connect`".to_string(),
                ));
            }
            switch_to(session, &id).await?;
            tab_reply(session, space, "switch", Some(id)).await
        }
        "close" => {
            let id = match target.map(str::trim).filter(|w| !w.is_empty()) {
                Some(w) => resolve_tab(session, w).await?,
                None => session.client.target_id().to_string(),
            };
            let isolated = session.state.is_attached()
                && (session.state.pinned || session.state.tab_group.is_some());
            let closing_current = id == session.client.target_id();
            if isolated && !closing_current {
                return Err(AbError::Policy(
                    "当前 attached Space 已钉住专属标签页（--pin-tab / --tab-group），拒绝关闭用户其他标签页".to_string(),
                ));
            }
            session
                .client
                .browser_call("Target.closeTarget", json!({ "targetId": id }))
                .await?;
            if isolated && closing_current {
                crate::attach::release_tab_lock(&id, space);
                let fresh = session.client.create_target("about:blank").await?;
                crate::attach::acquire_tab_lock(&fresh, space)?;
                switch_to(session, &fresh).await?;
            } else if closing_current {
                let remaining = page_ids(&session.client).await;
                if let Some(next) = remaining.first() {
                    switch_to(session, next).await?;
                } else {
                    let fresh = session.client.create_target("about:blank").await?;
                    switch_to(session, &fresh).await?;
                }
            }
            tab_reply(session, space, "close", Some(id)).await
        }
        other => Err(AbError::BadArg(format!(
            "tab 只支持 list/new/switch/close，收到: {other}"
        ))),
    }
}
