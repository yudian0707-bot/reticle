//! 命令执行层：CLI 直连与「常驻 serve 转发」共用同一份实现。
//!
//! 一条命令在这里只做两件事：
//! 1. 在**已经打开**的 [`Session`] 上执行（不负责开/关 Space）；
//! 2. 产出一份 [`Reply`]，里面同时带 `--json` 结构与人类可读文本。
//!
//! 这样 serve 的 `/cmd/<name>` 路由和 CLI 的 `--direct` 路径走的是同一段代码，
//! 输出的字节一致性由结构保证，而不是靠两边各写一遍再祈祷一致。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::action::{self, Approval, ScrollSpec, Target};
use crate::error::{AbError, Result};
use crate::snapshot::{self, Scope};
use crate::space::Session;
use crate::stability;

use super::Policy;

/// serve 能否直接接管的命令（`/cmd/<op>` 的 op 名与 CLI 子命令一一对应）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "kebab-case")]
pub enum Op {
    Open {
        url: String,
    },
    Title,
    Url,
    Snapshot {
        format: String,
        scope: String,
        diff: bool,
    },
    Click {
        target: String,
        diff: bool,
    },
    Type {
        target: String,
        text: String,
        diff: bool,
    },
    Press {
        key: String,
        diff: bool,
    },
    Scroll {
        direction: String,
        diff: bool,
    },
    Screenshot {
        out: Option<String>,
    },
    Evaluate {
        expression: String,
    },
    Tabs,
    WaitFor {
        selector: Option<String>,
        text: Option<String>,
        timeout_ms: u64,
    },
    CdpRaw {
        method: String,
        params: Value,
        browser: bool,
    },
}

impl Op {
    /// 命令名（日志/路由用）。
    pub fn name(&self) -> &'static str {
        match self {
            Op::Open { .. } => "open",
            Op::Title => "title",
            Op::Url => "url",
            Op::Snapshot { .. } => "snapshot",
            Op::Click { .. } => "click",
            Op::Type { .. } => "type",
            Op::Press { .. } => "press",
            Op::Scroll { .. } => "scroll",
            Op::Screenshot { .. } => "screenshot",
            Op::Evaluate { .. } => "evaluate",
            Op::Tabs => "tabs",
            Op::WaitFor { .. } => "wait-for",
            Op::CdpRaw { .. } => "cdp-raw",
        }
    }

    /// 有副作用（重放会改页面状态）。serve 转发只在「请求没发出去」时才回退。
    pub fn has_side_effect(&self) -> bool {
        matches!(
            self,
            Op::Open { .. }
                | Op::Click { .. }
                | Op::Type { .. }
                | Op::Press { .. }
                | Op::Scroll { .. }
        )
    }
}

/// 执行结果：CLI 只按 `want_json` 选一种写法，不做二次加工。
#[derive(Debug, Clone)]
pub struct Reply {
    /// 与 CLI `--json` 完全一致的结构。
    pub json: Value,
    /// 非 `--json` 时的文本（前面可能多行）。
    pub human: String,
    /// 原样写出的文本（snapshot 紧凑文本 / 差分），不追加换行。
    pub raw: Option<String>,
}

impl Reply {
    /// 渲染成 stdout 的最终字节。
    pub fn render(&self, want_json: bool) -> String {
        if want_json {
            let mut text = serde_json::to_string(&self.json).unwrap_or_default();
            text.push('\n');
            return text;
        }
        match &self.raw {
            Some(raw) => raw.clone(),
            None => format!("{}\n", self.human.trim_end()),
        }
    }
}

/// 打开会话**之前**就能判定的参数/策略错误。
///
/// 语义与 S1/S2 一致：参数错、域名被拦，都不该先把内核拉起来
/// （否则内核恰好起不来时，退出码会从 2/5 变成 3）。
pub fn precheck(policy: &Policy, op: &Op) -> Result<()> {
    match op {
        Op::Open { url } => {
            let target = crate::url::normalise(url);
            policy.check_url(&target)?;
        }
        Op::Snapshot { format, scope, .. } => {
            match format.to_ascii_lowercase().as_str() {
                "json" | "text" => {}
                other => {
                    return Err(AbError::BadArg(format!(
                        "--format 只支持 text 或 json，收到: {other}"
                    )))
                }
            }
            Scope::parse(scope)?;
        }
        Op::Click { target, .. } | Op::Type { target, .. } => {
            Target::parse(target)?;
        }
        Op::Scroll { direction, .. } => {
            ScrollSpec::parse(direction)?;
        }
        Op::CdpRaw { method, params, .. } => {
            if method.trim().is_empty() {
                return Err(AbError::BadArg("cdp_raw 需要 method".to_string()));
            }
            if !params.is_null() && !params.is_object() {
                return Err(AbError::BadArg(
                    "cdp_raw 的 params 必须是 JSON 对象".to_string(),
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

/// ref → 所属子 frame 的 frameId（主 frame 的 ref 返回 None）。
fn frame_of(session: &Session, target: &Target) -> Option<String> {
    match target {
        Target::Ref(r) => session.state.frame_refs.get(r).cloned(),
        Target::Selector(_) => None,
    }
}

/// 在已打开的会话上执行一条命令。
pub async fn exec(
    session: &mut Session,
    space: &str,
    policy: &Policy,
    approve: Approval,
    op: Op,
) -> Result<Reply> {
    match op {
        Op::Open { url } => exec_open(session, space, policy, &url).await,
        Op::Title => {
            let value = session.client.current_title().await?;
            session.touch()?;
            Ok(Reply {
                json: json!({"ok": true, "space": space, "title": value}),
                human: value,
                raw: None,
            })
        }
        Op::Url => {
            let value = session.client.current_url().await?;
            session.touch()?;
            Ok(Reply {
                json: json!({"ok": true, "space": space, "url": value}),
                human: value,
                raw: None,
            })
        }
        Op::Snapshot {
            format,
            scope,
            diff,
        } => exec_snapshot(session, space, &format, &scope, diff).await,
        Op::Click { target, diff } => {
            let raw_target = target.clone();
            let target = Target::parse(&target)?;
            let frame = frame_of(session, &target);
            let outcome = match frame {
                Some(fid) => {
                    action::click_in_frame(&session.client, &fid, &target, approve, space).await?
                }
                None => {
                    action::click(
                        &session.client,
                        &target,
                        session.state.snapshot_doc_id.as_deref(),
                        approve,
                        space,
                    )
                    .await?
                }
            };
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "target": raw_target,
                    "mode": outcome.mode,
                    "tag": outcome.tag,
                    "name": outcome.name,
                }),
                human: format!(
                    "已点击 {} · {}<{}> {}",
                    target.describe(),
                    outcome.mode,
                    outcome.tag,
                    outcome.name
                ),
                raw: None,
            })
        }
        Op::Type { target, text, diff } => {
            let raw_target = target.clone();
            let target = Target::parse(&target)?;
            let frame = frame_of(session, &target);
            let value = match frame {
                Some(fid) => action::type_in_frame(&session.client, &fid, &target, &text).await?,
                None => {
                    action::type_text(
                        &session.client,
                        &target,
                        &text,
                        session.state.snapshot_doc_id.as_deref(),
                    )
                    .await?
                }
            };
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({"ok": true, "space": space, "target": raw_target, "value": value}),
                human: format!("已输入到 {}: {:?}", target.describe(), value),
                raw: None,
            })
        }
        Op::Press { key, diff } => {
            action::press(&session.client, &key).await?;
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({"ok": true, "space": space, "key": key}),
                human: format!("已按键: {key}"),
                raw: None,
            })
        }
        Op::Scroll { direction, diff } => {
            let spec = ScrollSpec::parse(&direction)?;
            let outcome = action::scroll(&session.client, spec).await?;
            session.touch()?;
            if diff {
                return exec_diff(session, space).await;
            }
            Ok(Reply {
                json: json!({
                    "ok": true,
                    "space": space,
                    "before": outcome.before,
                    "after": outcome.after,
                    "max": outcome.max,
                    "via_wheel": outcome.via_wheel,
                }),
                human: format!(
                    "滚动: {} -> {}（可滚上限 {}）{}",
                    outcome.before,
                    outcome.after,
                    outcome.max,
                    if outcome.via_wheel {
                        " · 鼠标滚轮回退"
                    } else {
                        ""
                    }
                ),
                raw: None,
            })
        }
        Op::Screenshot { out } => {
            let out: Option<PathBuf> = out.map(PathBuf::from);
            let path = action::screenshot(&session.client, out.as_deref(), space).await?;
            session.touch()?;
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            Ok(Reply {
                json: json!({"ok": true, "space": space, "path": path.display().to_string(), "bytes": size}),
                human: format!("截图: {}（{size} 字节）", path.display()),
                raw: None,
            })
        }
        Op::Evaluate { expression } => {
            let value = session.client.evaluate(&expression).await?;
            session.touch()?;
            let human = match &value {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            Ok(Reply {
                json: json!({"ok": true, "space": space, "value": value}),
                human,
                raw: None,
            })
        }
        Op::Tabs => exec_tabs(session, space).await,
        Op::WaitFor {
            selector,
            text,
            timeout_ms,
        } => exec_wait_for(session, space, selector, text, timeout_ms).await,
        Op::CdpRaw {
            method,
            params,
            browser,
        } => {
            if method.trim().is_empty() {
                return Err(AbError::BadArg("cdp_raw 需要 method".to_string()));
            }
            if !params.is_null() && !params.is_object() {
                return Err(AbError::BadArg(
                    "cdp_raw 的 params 必须是 JSON 对象".to_string(),
                ));
            }
            let params = if params.is_null() { json!({}) } else { params };
            let page = !browser;
            let result = if page {
                session.client.page_call(&method, params).await?
            } else {
                session.client.browser_call(&method, params).await?
            };
            session.touch()?;
            let value = json!({
                "ok": true,
                "space": space,
                "method": method,
                "page": page,
                "result": result,
            });
            let human = serde_json::to_string_pretty(&value["result"]).unwrap_or_default();
            Ok(Reply {
                json: value,
                human,
                raw: None,
            })
        }
    }
}

async fn exec_open(
    session: &mut Session,
    space: &str,
    policy: &Policy,
    raw_url: &str,
) -> Result<Reply> {
    let target = crate::url::normalise(raw_url);
    policy.check_url(&target)?;
    session.client.navigate(&target).await?;
    let settle = stability::wait(&session.client, stability::SettleOptions::open()).await;
    let notices = stability::notices(&session.client)
        .await
        .unwrap_or_default();
    let title = session.client.current_title().await.unwrap_or_default();
    let final_url = session.client.current_url().await.unwrap_or_default();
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
    for msg in &messages {
        human.push_str(&format!("\n注意: {msg}"));
    }
    Ok(Reply {
        json: json!({
            "ok": true,
            "space": space,
            "url": final_url,
            "title": title,
            "kernel": kernel,
            "settle": settle.to_json(),
            "notices": notices.to_json(),
        }),
        human,
        raw: None,
    })
}

async fn exec_snapshot(
    session: &mut Session,
    space: &str,
    format: &str,
    scope: &str,
    diff: bool,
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
    let scope = Scope::parse(scope)?;
    session.ensure_snapshot().await?;
    let settle = stability::wait(&session.client, stability::SettleOptions::snapshot()).await;
    let mut snap = snapshot::capture(&session.client, snapshot::Options { scope, diff }).await?;
    attach_settle(&mut snap.stats, &settle);
    session.remember_snapshot_doc(&snap.doc_id);
    session.remember_frame_refs(&snap.frame_refs);
    session.touch()?;

    let raw = if diff {
        Some(render_diff(&snap))
    } else {
        Some(snap.to_text())
    };
    Ok(Reply {
        json: snap.to_json(),
        human: String::new(),
        raw,
    })
}

/// 动作后的差分（`--diff`）。
async fn exec_diff(session: &mut Session, space: &str) -> Result<Reply> {
    session.ensure_snapshot().await?;
    let snap = snapshot::capture(
        &session.client,
        snapshot::Options {
            scope: Scope::Page,
            diff: true,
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

async fn exec_tabs(session: &mut Session, space: &str) -> Result<Reply> {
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

async fn exec_wait_for(
    session: &mut Session,
    space: &str,
    selector: Option<String>,
    text: Option<String>,
    timeout_ms: u64,
) -> Result<Reply> {
    let target = match (selector, text) {
        (Some(sel), None) => super::WaitTarget::Selector(sel),
        (None, Some(text)) => super::WaitTarget::Text(text),
        _ => {
            return Err(AbError::BadArg(
                "--selector 与 --text 必须二选一".to_string(),
            ))
        }
    };
    let started = Instant::now();
    let timeout = Duration::from_millis(timeout_ms);
    let deadline = started + timeout;
    loop {
        let expr = match &target {
            super::WaitTarget::Selector(sel) => format!(
                "!!document.querySelector({})",
                serde_json::to_string(sel).unwrap_or_else(|_| "\"\"".to_string())
            ),
            super::WaitTarget::Text(text) => format!(
                "!!document.body && document.body.innerText.includes({})",
                serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
            ),
        };
        let found = session
            .client
            .evaluate(&expr)
            .await?
            .as_bool()
            .unwrap_or(false);
        if found {
            let waited_ms = started.elapsed().as_millis() as u64;
            session.touch()?;
            let value = match &target {
                super::WaitTarget::Selector(sel) => {
                    json!({"ok": true, "space": space, "selector": sel, "waited_ms": waited_ms})
                }
                super::WaitTarget::Text(text) => {
                    json!({"ok": true, "space": space, "text": text, "waited_ms": waited_ms})
                }
            };
            let human = format!(
                "已出现（{waited_ms} ms）：{}",
                value["selector"]
                    .as_str()
                    .map(|s| format!("selector={s}"))
                    .or_else(|| value["text"].as_str().map(|t| format!("text={t:?}")))
                    .unwrap_or_default()
            );
            return Ok(Reply {
                json: value,
                human,
                raw: None,
            });
        }
        if Instant::now() >= deadline {
            let what = match &target {
                super::WaitTarget::Selector(sel) => format!("选择器 {sel}"),
                super::WaitTarget::Text(text) => format!("文本 {text:?}"),
            };
            return Err(AbError::ElementNotFound(format!(
                "wait_for 超时（{} ms）：{} 没出现",
                timeout.as_millis(),
                what
            )));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// 差分的人类可读输出：三条规则
/// * 无变化 → 就是一行 `unchanged`（要求 5 的硬要求，不能被「空输出」糊过去）；
/// * 有基线 → 只打变化部分；
/// * 页面换了（新文档没有基线）→ 退化成整页快照，避免 agent 以为「页面没变」。
fn render_diff(snap: &snapshot::Snapshot) -> String {
    let first = snap
        .diff
        .as_ref()
        .and_then(|d| d.get("first"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    match snap.diff_text() {
        Some(text) if !first => format!("{text}\n"),
        _ => format!(
            "# 页面已切换（新文档没有差分基线），下面是整页快照\n{}",
            snap.to_text()
        ),
    }
}

/// 把稳定判定的结果塞进快照 stats（`stats.settle`）。
///
/// 只进 JSON，不动紧凑文本：文本要与「上一次快照」逐字节可比（`--diff`/幂等），
/// 往里加一行时间戳式的东西会让每次快照都「变了」。
fn attach_settle(stats: &mut Value, settle: &stability::SettleReport) {
    if let Some(obj) = stats.as_object_mut() {
        obj.insert("settle".to_string(), settle.to_json());
    }
}
