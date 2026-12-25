//! 动作期观测（`--observe`）：把「这次动作之后页面到底发生了什么」折进返回体。
//!
//! 打开方式：CLI 全局 `--observe`（`reticle --observe click …`），或 serve 的
//! `/cmd/<op>` 请求体 `"observe": true`（CLI 自动带上）。
//!
//! 做法：动作前订阅 CDP 事件（`Runtime.enable` 在 attach 时已开，这里补 `Network.enable`），
//! 动作后 drain 收集到的事件，汇成
//! `{"net": {"count", "failed": [{url, status, error}]}, "console": [{level, text}], "page_errors": [...]}`。
//! 只在 `--observe` 时启用 —— 不开时零开销。

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::broadcast::error::TryRecvError;
use tokio::sync::broadcast::Receiver;

use crate::cdp::CdpClient;

/// 单类最多保留多少条（防刷屏页面把返回体撑爆）。
const MAX_ITEMS: usize = 20;
/// 等「在飞请求」收尾的上限。
const GRACE: Duration = Duration::from_millis(250);

/// 一次动作的观测器。
pub struct Observer {
    rx: Receiver<Value>,
    session_id: String,
    /// requestId → url（`Network.loadingFailed` 只带 requestId，不带 url）
    urls: HashMap<String, String>,
    /// requestId → 是否已经收尾（有响应 / 失败）
    done: HashMap<String, bool>,
    /// requestId → 请求详情（observe v2 的持久化用）
    pending: HashMap<String, Value>,
    /// 落在哪个 Space 的事件文件（None = 只做动作期摘要，不落盘）
    space: Option<String>,
    /// 本轮要落盘的事件（network / console / error）
    records: Vec<Value>,
    requests: u32,
    failed: Vec<Value>,
    console: Vec<Value>,
    page_errors: Vec<String>,
}

impl Observer {
    /// 开始观测：先订阅事件，再打开 Network 域。
    ///
    /// 顺序反了会漏掉 `Network.enable` 之后立刻触发的请求。
    pub async fn start(client: &CdpClient) -> Self {
        Self::start_for(client, None).await
    }

    /// 带 Space 的观测：结束时把 network / console / error 追加进该 Space 的事件文件。
    pub async fn start_for(client: &CdpClient, space: Option<String>) -> Self {
        let rx = client.subscribe();
        let session_id = client.session_id().to_string();
        // 某些内核版本没有 Network 域（少见）；开不了就当只收 console / 异常。
        if let Err(e) = client.page_call("Network.enable", json!({})).await {
            tracing::debug!(error = %e, "Network.enable 失败，观测只收 console/异常");
        }
        Self {
            rx,
            session_id,
            urls: HashMap::new(),
            done: HashMap::new(),
            pending: HashMap::new(),
            space,
            records: Vec::new(),
            requests: 0,
            failed: Vec::new(),
            console: Vec::new(),
            page_errors: Vec::new(),
        }
    }

    /// 把广播队列里已到的事件全部吃掉（非阻塞）。
    pub fn drain(&mut self) {
        loop {
            match self.rx.try_recv() {
                Ok(ev) => self.handle(&ev),
                Err(TryRecvError::Empty) | Err(TryRecvError::Closed) => break,
                // 慢消费者丢了几条：继续，剩下的还是有效的。
                Err(TryRecvError::Lagged(_)) => continue,
            }
        }
    }

    fn handle(&mut self, ev: &Value) {
        // 只收当前 page session 的事件（browser 级事件、别的 session 的不要）。
        if let Some(sid) = ev.get("sessionId").and_then(Value::as_str) {
            if sid != self.session_id {
                return;
            }
        }
        let params = ev.get("params").cloned().unwrap_or(Value::Null);
        match ev.get("method").and_then(Value::as_str).unwrap_or("") {
            "Network.requestWillBeSent" => {
                let rid = params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let url = params
                    .pointer("/request/url")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let method = params
                    .pointer("/request/method")
                    .and_then(Value::as_str)
                    .unwrap_or("GET")
                    .to_string();
                let headers = params
                    .pointer("/request/headers")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let start = params
                    .get("timestamp")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                self.pending.insert(
                    rid.clone(),
                    json!({
                        "method": method,
                        "url": url,
                        "request_headers": headers,
                        "start": start,
                    }),
                );
                self.requests += 1;
                self.urls.insert(rid.clone(), url);
                self.done.insert(rid, false);
            }
            "Network.responseReceived" => {
                let rid = params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let status = params
                    .pointer("/response/status")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                if let Some(pending) = self.pending.get_mut(&rid) {
                    if let Some(obj) = pending.as_object_mut() {
                        obj.insert("status".to_string(), json!(status));
                        obj.insert(
                            "mime".to_string(),
                            params
                                .pointer("/response/mimeType")
                                .cloned()
                                .unwrap_or(Value::Null),
                        );
                        obj.insert(
                            "response_headers".to_string(),
                            params
                                .pointer("/response/headers")
                                .cloned()
                                .unwrap_or_else(|| json!({})),
                        );
                    }
                }
                if status >= 400 {
                    let url = params
                        .pointer("/response/url")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    self.push_failed(json!({ "url": url, "status": status }));
                }
                self.done.insert(rid, true);
            }
            "Network.loadingFailed" => {
                let rid = params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                // canceled=true 通常是我们自己导航/中断造成的，不算页面失败。
                let canceled = params
                    .get("canceled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let error = params
                    .get("errorText")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if !canceled {
                    let url = self.urls.get(&rid).cloned().unwrap_or_default();
                    self.push_failed(json!({ "url": url, "status": Value::Null, "error": error }));
                }
                if let Some(mut pending) = self.pending.remove(&rid) {
                    if let Some(obj) = pending.as_object_mut() {
                        obj.remove("start");
                        obj.insert("kind".to_string(), json!("network"));
                        // canceled=true 是中断（导航 / window.stop() / 主动 abort）造成的，
                        // 不是失败：只记 canceled 标记，不写 error —— 否则 `network --failed`
                        // 会把被取消的请求当成失败请求。
                        if !canceled {
                            obj.insert("error".to_string(), json!(error));
                        }
                        obj.insert("canceled".to_string(), json!(canceled));
                    }
                    self.push_record(pending);
                }
                self.done.insert(rid, true);
            }
            "Network.loadingFinished" => {
                let rid = params
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let end = params
                    .get("timestamp")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                if let Some(mut pending) = self.pending.remove(&rid) {
                    if let Some(obj) = pending.as_object_mut() {
                        let start = obj.get("start").and_then(Value::as_f64).unwrap_or(end);
                        obj.remove("start");
                        obj.insert(
                            "ms".to_string(),
                            json!(((end - start).max(0.0) * 1000.0).round() as u64),
                        );
                        obj.insert("kind".to_string(), json!("network"));
                    }
                    self.push_record(pending);
                }
                self.done.insert(rid, true);
            }
            "Runtime.consoleAPICalled" => {
                let level = params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("log")
                    .to_string();
                let text = args_text(params.get("args"));
                let item = json!({ "level": level, "text": clip(&text, 300) });
                self.push_console(item.clone());
                let mut rec = item;
                if let Some(obj) = rec.as_object_mut() {
                    obj.insert("kind".to_string(), json!("console"));
                }
                self.push_record(rec);
            }
            "Runtime.exceptionThrown" => {
                let d = params
                    .get("exceptionDetails")
                    .cloned()
                    .unwrap_or(Value::Null);
                let text = d
                    .pointer("/exception/description")
                    .and_then(Value::as_str)
                    .or_else(|| d.get("text").and_then(Value::as_str))
                    .unwrap_or("")
                    .to_string();
                if !text.is_empty() {
                    let clipped = clip(&text, 300);
                    self.push_error(clipped.clone());
                    self.push_record(json!({
                        "kind": "error",
                        "text": clipped,
                        "url": d.get("url").and_then(Value::as_str).unwrap_or_default(),
                        "line": d.get("lineNumber").cloned().unwrap_or(Value::Null),
                    }));
                }
            }
            _ => {}
        }
    }

    fn push_failed(&mut self, item: Value) {
        if self.failed.len() < MAX_ITEMS {
            self.failed.push(item);
        }
    }
    fn push_console(&mut self, item: Value) {
        if self.console.len() < MAX_ITEMS {
            self.console.push(item);
        }
    }
    /// 落盘记录（单轮最多 300 条，防一次动作把文件刷爆）。
    fn push_record(&mut self, value: Value) {
        const REC_CAP: usize = 300;
        if self.records.len() < REC_CAP {
            self.records.push(value);
        }
    }

    fn push_error(&mut self, text: String) {
        if self.page_errors.len() < MAX_ITEMS {
            self.page_errors.push(text);
        }
    }

    fn in_flight(&self) -> bool {
        self.done.values().any(|d| !*d)
    }

    /// 等「在飞请求」收尾（最多 [`GRACE`]），然后给出摘要。
    pub async fn finish(mut self) -> Value {
        self.drain();
        let deadline = tokio::time::Instant::now() + GRACE;
        while self.in_flight() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
            self.drain();
        }
        let summary = self.summary();
        if let Some(space) = self.space.clone() {
            let records = std::mem::take(&mut self.records);
            if let Err(e) = crate::events::append(&space, records) {
                tracing::debug!(error = %e, space = %space, "事件落盘失败");
            }
        }
        summary
    }

    /// 当前已收集到的摘要（JSON）。
    pub fn summary(&self) -> Value {
        json!({
            "net": { "count": self.requests, "failed": self.failed },
            "console": self.console,
            "page_errors": self.page_errors,
        })
    }
}

/// 一句人类可读的观测摘要（只有确实有内容才给）。
pub fn human_line(v: &Value) -> Option<String> {
    let failed = v
        .pointer("/net/failed")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let requests = v.pointer("/net/count").and_then(Value::as_u64).unwrap_or(0);
    let console = v
        .get("console")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let errors = v
        .get("page_errors")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if requests == 0 && console == 0 && errors == 0 {
        return None;
    }
    let mut parts = vec![format!("请求 {requests}")];
    if failed > 0 {
        let first = v
            .pointer("/net/failed/0")
            .map(|f| {
                let url = f.get("url").and_then(Value::as_str).unwrap_or("");
                match f.get("status").and_then(Value::as_i64) {
                    Some(st) => format!("{st} {}", clip(url, 80)),
                    None => format!(
                        "{} {}",
                        f.get("error").and_then(Value::as_str).unwrap_or("failed"),
                        clip(url, 80)
                    ),
                }
            })
            .unwrap_or_default();
        parts.push(format!("失败 {failed}（{first}）"));
    }
    if errors > 0 {
        parts.push(format!("页面异常 {errors}"));
    }
    if console > 0 {
        parts.push(format!("console {console}"));
    }
    Some(format!("观测: {}", parts.join(" · ")))
}

/// `Runtime.consoleAPICalled` 的 args（RemoteObject 数组）→ 一行文本。
fn args_text(args: Option<&Value>) -> String {
    let Some(arr) = args.and_then(Value::as_array) else {
        return String::new();
    };
    arr.iter()
        .map(|a| {
            if let Some(s) = a.get("value").and_then(Value::as_str) {
                s.to_string()
            } else if let Some(d) = a.get("description").and_then(Value::as_str) {
                d.to_string()
            } else {
                a.get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}
