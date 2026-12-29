//! 自写 CDP 客户端。
//!
//! 只用 `tokio-tungstenite` + `serde_json::Value`，不依赖 `chromiumoxide`，
//! 避免 CDP 定义漂移带来的版本风险（见 `docs/spec-s0-s1.md`）。

pub mod protocol;
pub mod transport;

use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::{AbError, Result};
use protocol::{TargetInfo, VersionInfo};
use transport::CdpTransport;

/// 页面就绪轮询的间隔与上限。
const READY_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(50);
const READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
/// 导航失败后的重试次数（含首次）。
const NAVIGATE_ATTEMPTS: u32 = 2;
/// 两次导航尝试之间的间隔。
const NAVIGATE_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(250);

/// 这个导航错误是不是瞬时错误（只有瞬时错误才值得重试一次）。
///
/// `ERR_ABORTED`（内核刚启动 / 与另一个实例抢启动时第一次导航被打断）是典型；
/// `ERR_NAME_NOT_RESOLVED`、`ERR_CONNECTION_REFUSED` 与内核错误页这类确定性失败
/// 重试只会白等一轮超时，不重试。
fn is_transient_navigate_error(message: &str) -> bool {
    const NEEDLES: [&str; 3] = [
        "ERR_ABORTED",
        "ERR_CONNECTION_RESET",
        "ERR_CONNECTION_CLOSED",
    ];
    NEEDLES.iter().any(|n| message.contains(n))
}

/// 内置页 / 扩展页（`edge://`、`chrome-extension://` 等）：不是我们打开的网页。
fn is_internal_page(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    [
        "edge://",
        "chrome://",
        "chrome-extension://",
        "chrome-untrusted://",
        "chrome-error://",
        "devtools://",
        "extension://",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
}

/// reticle 引擎（注入脚本 + 动作探针）所在的 isolated world 名。
///
/// 主 frame 的引擎都跑在这个命名 isolated world 里：页面主世界既看不到
/// `window.__ab` / `__abRefs` 等全局，页面对主世界的投毒也影响不到引擎。
/// 子 frame 用另一个名字（`snapshot::frames::FRAME_WORLD`）。
pub const ISOLATED_WORLD: &str = "reticle";

/// 这个 CDP 错误是不是「isolated world 的上下文没了」（文档导航/重建）。
fn is_context_gone(message: &str) -> bool {
    const NEEDLES: [&str; 4] = [
        "Cannot find context",
        "Execution context was destroyed",
        "Inspected target navigated",
        "Cannot find default execution context",
    ];
    NEEDLES.iter().any(|n| message.contains(n))
}

/// 一个已 attach 到某个 page target 的 CDP 会话。
///
/// `Clone` 只复制句柄：WebSocket 连接、isolated world 缓存与 `ready_timed_out`
/// 都是共享的（Arc）。对话流 / 设备池用它把同一条连接借给「弹框快通道」。
#[derive(Clone)]
pub struct CdpClient {
    transport: CdpTransport,
    session_id: String,
    target_id: String,
    ws_url: String,
    /// 引擎 isolated world 的缓存：`(frameId, executionContextId)`。
    /// 文档导航后 contextId 失效，`evaluate_isolated` 捕获到对应错误时清掉重建。
    isolated_ctx: std::sync::Arc<std::sync::Mutex<Option<(String, i64)>>>,
    /// 最近一次导航里 `wait_ready` 是否超时（给 `open` 报告透出 `ready_timed_out`）。
    ready_timed_out: std::sync::Arc<AtomicBool>,
}

impl CdpClient {
    /// 底层 CDP transport 是否已关闭（会话池据此直接淘汰死连接）。
    pub fn transport_closed(&self) -> bool {
        self.transport.is_closed()
    }

    /// 连接 browser 级 WebSocket。此时还没有 page session。
    pub async fn connect(ws_url: &str) -> Result<Self> {
        let transport = CdpTransport::connect(ws_url).await?;
        Ok(Self {
            transport,
            session_id: String::new(),
            target_id: String::new(),
            ws_url: ws_url.to_string(),
            isolated_ctx: std::sync::Arc::new(std::sync::Mutex::new(None)),
            ready_timed_out: std::sync::Arc::new(AtomicBool::new(false)),
        })
    }

    /// 连接并 attach 到一个 page target。
    ///
    /// `prefer_target` 命中时复用该 target（保证跨 CLI 进程操作的是同一个 tab），
    /// 否则挑第一个 page target；一个都没有就新建。
    pub async fn connect_page(ws_url: &str, prefer_target: Option<&str>) -> Result<Self> {
        let mut client = Self::connect(ws_url).await?;
        client.attach_page(prefer_target).await?;
        Ok(client)
    }

    /// 带墙钟与 auth token 的连接（attach 用）：只建 browser 级连接，还没 attach page。
    ///
    /// 返回 `(client, 服务端新发的 token)`；握手失败的细分原因由调用方决定怎么讲给用户听
    /// （Chrome 144+ 授权超时 / 403 拒绝 / 其他）。
    pub async fn connect_with_token(
        ws_url: &str,
        timeout: std::time::Duration,
        auth_token: Option<&str>,
    ) -> std::result::Result<(Self, Option<String>), transport::WsConnectError> {
        let (transport, issued) = CdpTransport::connect_with(ws_url, timeout, auth_token).await?;
        Ok((
            Self {
                transport,
                session_id: String::new(),
                target_id: String::new(),
                ws_url: ws_url.to_string(),
                isolated_ctx: std::sync::Arc::new(std::sync::Mutex::new(None)),
                ready_timed_out: std::sync::Arc::new(AtomicBool::new(false)),
            },
            issued,
        ))
    }

    /// 当前 ws 地址。
    pub fn ws_url(&self) -> &str {
        &self.ws_url
    }

    /// 当前 page target id。
    pub fn target_id(&self) -> &str {
        &self.target_id
    }

    /// 当前 session id。
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// browser 级命令（不带 sessionId）。
    pub async fn browser_call(&self, method: &str, params: Value) -> Result<Value> {
        self.transport.call(method, params, None).await
    }

    /// page 级命令（带 sessionId）。
    pub async fn page_call(&self, method: &str, params: Value) -> Result<Value> {
        if self.session_id.is_empty() {
            return Err(AbError::cdp(format!(
                "尚未 attach page target，无法调用 {method}"
            )));
        }
        let sid = self.session_id.clone();
        self.transport.call(method, params, Some(&sid)).await
    }

    /// 任意 session 的命令（OOPIF 等子 target 的扁平会话）。
    pub async fn session_call(
        &self,
        session_id: &str,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        self.transport.call(method, params, Some(session_id)).await
    }

    /// 订阅 CDP 事件（例如 `Page.loadEventFired`）。
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<Value> {
        self.transport.subscribe()
    }

    /// 选取并 attach page target，然后 `Page/Runtime/DOM.enable`。
    ///
    /// 选 tab 的顺序：上次记录的 target → `about:blank`（我们自己拉起的那个空页）
    /// → 第一个不是内置页/扩展页的 tab → 第一个 page → 新建。
    /// 不能只看「第一个 page」：机器上装了扩展时（.22 的 profile 里就有被策略装上的扩展），
    /// 内核重启后可能已经存在扩展页 tab，直接 attach 后会把页面操作做到扩展页上。
    pub async fn attach_page(&mut self, prefer_target: Option<&str>) -> Result<()> {
        self.attach_page_ex(prefer_target, true).await
    }

    /// [`Self::attach_page`] 的可调版本：`bring_to_front=false` 不动用户的前台标签页
    /// （接管用户自己的浏览器时用：截图/输入走 CDP，不靠前台）。
    pub async fn attach_page_ex(
        &mut self,
        prefer_target: Option<&str>,
        bring_to_front: bool,
    ) -> Result<()> {
        let targets = self.list_targets().await?;
        let pages: Vec<&TargetInfo> = targets.iter().filter(|t| t.kind == "page").collect();

        let chosen = prefer_target
            .and_then(|want| pages.iter().find(|t| t.target_id == want).copied())
            .or_else(|| {
                pages
                    .iter()
                    .find(|t| t.url.trim().eq_ignore_ascii_case("about:blank"))
                    .copied()
            })
            .or_else(|| pages.iter().find(|t| !is_internal_page(&t.url)).copied())
            .or_else(|| pages.first().copied())
            .map(|t| t.target_id.clone());

        let target_id = match chosen {
            Some(id) => id,
            None => self.create_target("about:blank").await?,
        };
        self.attach_target(&target_id, bring_to_front).await
    }

    /// attach 到一个**已经确定存在**的 target，并 `Page/Runtime/DOM.enable`。
    ///
    /// 与 [`Self::attach_page_ex`] 不同：这里不重新选 tab —— pinned 标签页被关掉时
    /// 调用方要拿到明确的「标签页没了」错误，而不是被悄悄换成别的 tab。
    pub async fn attach_target(&mut self, target_id: &str, bring_to_front: bool) -> Result<()> {
        let attached = self
            .browser_call(
                "Target.attachToTarget",
                json!({"targetId": target_id, "flatten": true}),
            )
            .await?;
        let session_id = protocol::parse_session_id(&attached).ok_or_else(|| {
            AbError::cdp(format!("attach target {target_id} 后没有拿到 sessionId"))
        })?;

        self.target_id = target_id.to_string();
        self.session_id = session_id;
        // 换 target / 换 tab 后旧的 isolated world contextId 一定失效，先清掉。
        self.drop_isolated_context();

        // spec 第 5 步：Page.enable / Runtime.enable / DOM.enable 并发（0.6.0）。
        // 三个 enable 互不依赖，串行 await 白白多两个往返（直连 open 实测 −30~60ms）。
        tokio::try_join!(
            self.page_call("Page.enable", Value::Null),
            self.page_call("Runtime.enable", Value::Null),
            self.page_call("DOM.enable", Value::Null),
        )?;

        // 协议层去 headless 标记：内核自报 HeadlessChrome UA 时，用
        // Emulation.setUserAgentOverride 换成同版本 Chrome UA（不写 JS 猴补丁）。
        let mut headless = false;
        if let Ok(version) = self.browser_call("Browser.getVersion", Value::Null).await {
            if let Some(ua) = version.get("userAgent").and_then(Value::as_str) {
                if ua.contains("HeadlessChrome") {
                    headless = true;
                    let cleaned = ua.replace("HeadlessChrome", "Chrome");
                    let _ = self
                        .page_call(
                            "Emulation.setUserAgentOverride",
                            json!({ "userAgent": cleaned }),
                        )
                        .await;
                }
            }
        }
        if bring_to_front && !headless {
            // 让受控 tab 处于前台，保证截图与输入稳定。headless 没有前台可言，跳过。
            let _ = self.page_call("Page.bringToFront", Value::Null).await;
        }

        tracing::debug!(target_id = %self.target_id, session_id = %self.session_id, bring_to_front, "已 attach page target");
        Ok(())
    }

    /// 列出所有 target。
    pub async fn list_targets(&self) -> Result<Vec<TargetInfo>> {
        let result = self.browser_call("Target.getTargets", Value::Null).await?;
        Ok(protocol::parse_targets(&result))
    }

    /// 新建一个 page target。
    pub async fn create_target(&self, url: &str) -> Result<String> {
        let result = self
            .browser_call("Target.createTarget", json!({"url": url}))
            .await?;
        result
            .get("targetId")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| AbError::cdp("Target.createTarget 未返回 targetId"))
    }

    /// 浏览器版本信息（`Browser.getVersion`）。
    pub async fn browser_version(&self) -> Result<VersionInfo> {
        let result = self.browser_call("Browser.getVersion", Value::Null).await?;
        Ok(serde_json::from_value(result)?)
    }

    /// 内核**主进程**的 pid（`SystemInfo.getProcessInfo` 里 `type == "browser"` 那条）。
    ///
    /// 为什么不能直接用 spawn 返回的 pid：Edge 的 `msedge.exe` 有时只是启动器，
    /// 拉起真正的主进程后自己立刻退出（实测落盘 pid 在后续操作里已不存在，
    /// 而浏览器还活着）。拿这个 stub pid 去 `taskkill` 什么也杀不掉，
    /// 于是「杀了但没死」→ 同 profile 再起第二个实例 → 被单实例转发 → 20s 超时。
    /// 主进程 pid 只有 CDP 说得准。
    pub async fn browser_process_id(&self) -> Result<u32> {
        let result = self
            .browser_call("SystemInfo.getProcessInfo", Value::Null)
            .await?;
        let infos = result
            .get("processInfo")
            .and_then(Value::as_array)
            .ok_or_else(|| AbError::cdp("SystemInfo.getProcessInfo 未返回 processInfo"))?;
        infos
            .iter()
            .find(|p| p.get("type").and_then(Value::as_str) == Some("browser"))
            .and_then(|p| p.get("id").and_then(Value::as_u64))
            .and_then(|id| u32::try_from(id).ok())
            .ok_or_else(|| AbError::cdp("SystemInfo.getProcessInfo 里找不到 browser 进程"))
    }

    /// 浏览器级读取全部 cookie（`Storage.getCookies`）。
    pub async fn get_all_cookies(&self) -> Result<Vec<Value>> {
        let result = self.browser_call("Storage.getCookies", Value::Null).await?;
        Ok(result
            .get("cookies")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    /// 浏览器级写入 cookie（`Storage.setCookies`，参数是 CookieParam 数组）。
    pub async fn set_cookies(&self, cookies: &[Value]) -> Result<()> {
        self.browser_call("Storage.setCookies", json!({ "cookies": cookies }))
            .await?;
        Ok(())
    }

    /// 当前 page target 数量（`Target.getTargets` 里 `type == "page"`）。
    pub async fn page_count(&self) -> Result<usize> {
        Ok(self
            .list_targets()
            .await?
            .iter()
            .filter(|t| t.kind == "page")
            .count())
    }

    /// 在页面里执行表达式，`returnByValue`；有异常直接变成错误。
    pub async fn evaluate(&self, expression: &str) -> Result<Value> {
        let result = self
            .page_call(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true,
                    "userGesture": true,
                    "replMode": false,
                }),
            )
            .await?;
        protocol::parse_evaluate(&result)
    }

    /// 当前文档主 frame 的引擎 isolated world 上下文 id（缓存；失效时清掉重建）。
    pub async fn isolated_context(&self) -> Result<i64> {
        if let Ok(guard) = self.isolated_ctx.lock() {
            if let Some((_, ctx)) = guard.as_ref() {
                return Ok(*ctx);
            }
        }
        let tree = self.page_call("Page.getFrameTree", Value::Null).await?;
        let frame_id = tree
            .pointer("/frameTree/frame/id")
            .and_then(Value::as_str)
            .ok_or_else(|| AbError::cdp("Page.getFrameTree 没有返回主 frame id"))?
            .to_string();
        let created = self
            .page_call(
                "Page.createIsolatedWorld",
                json!({ "frameId": frame_id, "worldName": ISOLATED_WORLD }),
            )
            .await?;
        let ctx = created
            .get("executionContextId")
            .and_then(Value::as_i64)
            .ok_or_else(|| AbError::cdp("Page.createIsolatedWorld 没有返回 executionContextId"))?;
        if let Ok(mut guard) = self.isolated_ctx.lock() {
            *guard = Some((frame_id, ctx));
        }
        Ok(ctx)
    }

    /// 丢弃缓存的 isolated world 上下文（文档换过 / 上下文失效之后）。
    pub fn drop_isolated_context(&self) {
        if let Ok(mut guard) = self.isolated_ctx.lock() {
            *guard = None;
        }
    }

    /// 在引擎 isolated world 里求值（`returnByValue`）。
    ///
    /// 页面主世界的 [`Self::evaluate`] 留给 agent 面的 `reticle evaluate`；
    /// 引擎自己的脚本（注入引擎、ref 解析、动作探针）一律走这条。
    /// 导航后缓存的 contextId 会失效：识别到「context 没了」的错误就重建一次再试。
    pub async fn evaluate_isolated(&self, expression: &str) -> Result<Value> {
        let raw = self.call_isolated(expression, true, None).await?;
        protocol::parse_evaluate(&raw)
    }

    /// isolated world 求值但按 `objectId` 返回（不按值序列化；upload 拿元素句柄用）。
    pub async fn evaluate_isolated_object(
        &self,
        expression: &str,
        object_group: &str,
    ) -> Result<Option<String>> {
        let raw = self
            .call_isolated(expression, false, Some(object_group))
            .await?;
        Ok(raw
            .pointer("/result/objectId")
            .and_then(Value::as_str)
            .map(str::to_string))
    }

    async fn call_isolated(
        &self,
        expression: &str,
        return_by_value: bool,
        object_group: Option<&str>,
    ) -> Result<Value> {
        for attempt in 0..2 {
            let context_id = self.isolated_context().await?;
            let mut params = json!({
                "expression": expression,
                "contextId": context_id,
                "returnByValue": return_by_value,
                "awaitPromise": true,
                "userGesture": true,
                "replMode": false,
            });
            if let Some(group) = object_group {
                params["objectGroup"] = json!(group);
            }
            match self.page_call("Runtime.evaluate", params).await {
                Ok(value) => return Ok(value),
                Err(e) if attempt == 0 && is_context_gone(&e.to_string()) => {
                    self.drop_isolated_context();
                }
                Err(e) => return Err(e),
            }
        }
        Err(AbError::cdp("isolated world 求值重试后仍失败"))
    }

    /// 导航到 `url`，等页面就绪，并确认内核没有渲染「错误页」。
    ///
    /// 只对瞬时错误（`ERR_ABORTED` 等）重试一次；`ERR_NAME_NOT_RESOLVED` 与内核
    /// 错误页这类确定性失败不重试（省掉一整轮 20s+ 的就绪超时）。
    pub async fn navigate(&self, url: &str) -> Result<()> {
        self.ready_timed_out.store(false, Ordering::Relaxed);
        let mut last = None;
        for attempt in 1..=NAVIGATE_ATTEMPTS {
            match self.navigate_once(url).await {
                Ok(()) => return Ok(()),
                Err(e) => {
                    let transient = is_transient_navigate_error(&e.to_string());
                    tracing::warn!(attempt, url, error = %e, transient, "导航失败");
                    if attempt < NAVIGATE_ATTEMPTS && transient {
                        tokio::time::sleep(NAVIGATE_RETRY_DELAY).await;
                        last = Some(e);
                        continue;
                    }
                    return Err(e);
                }
            }
        }
        Err(last.unwrap_or_else(|| AbError::cdp(format!("导航到 {url} 失败"))))
    }

    /// 最近一次导航里 `wait_ready` 是否超时（`open` 报告透出 `ready_timed_out`）。
    pub fn ready_timed_out(&self) -> bool {
        self.ready_timed_out.load(Ordering::Relaxed)
    }

    /// 单次导航：`Page.navigate` → 等就绪 → 检查是否落在内核错误页。
    async fn navigate_once(&self, url: &str) -> Result<()> {
        crate::watchdog::stage("导航到目标页");
        let result = self.page_call("Page.navigate", json!({"url": url})).await?;
        if let Some(err) = result.get("errorText").and_then(Value::as_str) {
            return Err(AbError::cdp(format!("导航到 {url} 失败: {err}")));
        }
        self.wait_ready().await?;
        self.reject_error_page(url).await
    }

    /// 内核渲染出自己的错误页（neterror）时给出明确错误。
    ///
    /// 不检查的话，上层会把错误页当成加载成功：它的 `document.title` 就是
    /// 请求的 URL 原文，`snapshot` 也只能拿到「重新加载」按钮。
    async fn reject_error_page(&self, url: &str) -> Result<()> {
        let probe = self
            .evaluate_isolated(
                "(() => ({ \
                   err: !!document.querySelector('#main-frame-error'), \
                   title: String(document.title || ''), \
                   href: String(location.href || '') \
                 }))()",
            )
            .await?;
        if probe.get("err").and_then(Value::as_bool) == Some(true) {
            let title = probe.get("title").and_then(Value::as_str).unwrap_or("");
            return Err(AbError::cdp(format!(
                "导航到 {url} 后内核渲染了错误页（标题 \"{title}\"）：目标站点不可达或被内核拒绝"
            )));
        }
        Ok(())
    }

    /// 轮询 `document.readyState` 直到 `complete`。
    pub async fn wait_ready(&self) -> Result<()> {
        let deadline = tokio::time::Instant::now() + READY_TIMEOUT;
        loop {
            match self.evaluate_isolated("document.readyState").await {
                Ok(Value::String(state)) if state == "complete" => return Ok(()),
                Ok(_) => {}
                Err(e) => tracing::debug!("就绪轮询中: {e}"),
            }
            if tokio::time::Instant::now() >= deadline {
                self.ready_timed_out.store(true, Ordering::Relaxed);
                tracing::warn!("页面 readyState 未在超时内变为 complete，继续执行");
                return Ok(());
            }
            tokio::time::sleep(READY_POLL_INTERVAL).await;
        }
    }

    /// 当前页面 url / title。
    pub async fn current_url(&self) -> Result<String> {
        Ok(self
            .evaluate_isolated("location.href")
            .await?
            .as_str()
            .unwrap_or_default()
            .to_string())
    }

    /// 当前页面标题。
    pub async fn current_title(&self) -> Result<String> {
        Ok(self
            .evaluate_isolated("document.title")
            .await?
            .as_str()
            .unwrap_or_default()
            .to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::is_transient_navigate_error;

    #[test]
    fn only_transient_navigate_errors_are_retried() {
        assert!(is_transient_navigate_error(
            "导航到 x 失败: net::ERR_ABORTED"
        ));
        assert!(is_transient_navigate_error("net::ERR_CONNECTION_RESET"));
        assert!(!is_transient_navigate_error("net::ERR_NAME_NOT_RESOLVED"));
        assert!(!is_transient_navigate_error("net::ERR_CONNECTION_REFUSED"));
        assert!(!is_transient_navigate_error("内核渲染了错误页"));
    }
}
