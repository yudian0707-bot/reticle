use super::*;
use crate::action::{self, Target};
use crate::error::{AbError, Result};
use crate::space::Session;
use serde_json::json;

/// 处理 JS 对话框（`accept` / `dismiss`）：走**轻量通道**，不碰完整会话。
///
/// 对话框开着时渲染进程被 JS 阻塞，`Session::open` 里的 `Page.enable` /
/// `Runtime.enable` 等不到回应（实测卡满 20 s 超时），所以这里只连 browser ws +
/// attach page target 就发 `Page.handleJavaScriptDialog`（见
/// [`crate::space::DialogChannel`]）。CLI 直连与 MCP 入口都先调本函数，
/// 免得为了「处理一个弹框」先把内核会话卡住。
pub async fn exec_dialog_light(space: &str, op: &Op) -> Result<Reply> {
    match op {
        Op::Dialog { action } => run_dialog(space, action).await,
        other => Err(AbError::BadArg(format!(
            "exec_dialog_light 只处理 dialog，收到: {}",
            other.name()
        ))),
    }
}

/// `dialog` 的实际动作 + 返回形状（`exec` 与 [`exec_dialog_light`] 共用）。
pub(crate) async fn run_dialog(space: &str, raw_action: &str) -> Result<Reply> {
    let accept = parse_dialog_action(raw_action)?;
    crate::space::DialogChannel::connect(space)
        .await?
        .handle_dialog(accept)
        .await?;
    Ok(dialog_reply(space, accept))
}

/// 已有缓存会话时，直接用它与页面的连接发 `Page.handleJavaScriptDialog`。
///
/// 与 [`exec_dialog_light`] 的区别：不新建连接（`Page.enable` 早已由缓存会话做过），
/// 也不抢 `sess` 互斥锁 —— 弹框会把渲染进程卡住，锁可能正被一条长命令握着。
pub async fn dialog_with_client(
    client: &crate::cdp::CdpClient,
    space: &str,
    raw_action: &str,
) -> Result<Reply> {
    let accept = parse_dialog_action(raw_action)?;
    let verb = if accept { "接受" } else { "取消" };
    match client
        .page_call("Page.handleJavaScriptDialog", json!({ "accept": accept }))
        .await
    {
        Ok(_) => Ok(dialog_reply(space, accept)),
        Err(e) => {
            let text = e.to_string().to_lowercase();
            if text.contains("no dialog") || text.contains("not showing") {
                Err(AbError::Other(format!(
                    "当前没有打开的 JS 对话框，无法{verb}（对话框得由页面自己触发：alert / confirm / prompt）"
                )))
            } else {
                Err(e)
            }
        }
    }
}

/// 危险动作预检（不点击）：给 MCP 的 MRTR 第一轮与 click 共用。
pub async fn danger_of(session: &Session, raw_target: &str) -> Result<(bool, String)> {
    let target = Target::parse(raw_target)?;
    // ref 落在 iframe/OOPIF 里：probe 必须进那个 frame 跑（主世界找不到它的 ref）。
    if let Target::Ref(r) = &target {
        if let Some(fid) = session.state.frame_refs.get(r) {
            return action::probe_danger_in_frame(&session.client, fid, &target).await;
        }
    }
    action::probe_danger(
        &session.client,
        &target,
        session.state.snapshot_doc_id.as_deref(),
    )
    .await
}

/// `type --submit` 的危险表单预检（给 CLI 闸门与 MCP MRTR 共用）。
pub async fn submit_danger_of(session: &Session, raw_target: &str) -> Result<(bool, String)> {
    let target = Target::parse(raw_target)?;
    if let Target::Ref(r) = &target {
        if let Some(fid) = session.state.frame_refs.get(r) {
            return action::probe_submit_danger_in_frame(&session.client, fid, &target).await;
        }
    }
    action::probe_submit_danger(
        &session.client,
        &target,
        session.state.snapshot_doc_id.as_deref(),
    )
    .await
}

/// `dialog` 的返回形状（两条路共用：api 成功后的 Reply）。
pub(crate) fn dialog_reply(space: &str, accept: bool) -> Reply {
    let action = if accept { "accept" } else { "dismiss" };
    Reply {
        json: json!({
            "ok": true,
            "space": space,
            "action": action,
            "accepted": accept,
        }),
        human: format!(
            "已{} JS 对话框（Page.handleJavaScriptDialog accept={accept}）",
            if accept { "接受" } else { "取消" }
        ),
        raw: None,
    }
}

/// `dialog accept|dismiss` → `true`（接受）/ `false`（取消）。
pub(crate) fn parse_dialog_action(raw: &str) -> Result<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "accept" | "ok" | "true" => Ok(true),
        "dismiss" | "cancel" | "false" => Ok(false),
        other => Err(AbError::BadArg(format!(
            "dialog 只接受 accept 或 dismiss，收到: {other}"
        ))),
    }
}

/// `fetch --method` 只放行这几个（其余方法浏览器会拒，或者拼不出预检请求）。
pub(crate) fn check_fetch_method(method: &str) -> Result<()> {
    match method.trim().to_ascii_uppercase().as_str() {
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" => Ok(()),
        other => Err(AbError::BadArg(format!(
            "fetch --method 只支持 GET/POST/PUT/PATCH/DELETE/HEAD，收到: {other}"
        ))),
    }
}

/// ref → 所属子 frame 的 frameId（主 frame 的 ref 返回 None）。
pub(crate) fn frame_of(session: &Session, target: &Target) -> Option<String> {
    match target {
        Target::Ref(r) => session.state.frame_refs.get(r).cloned(),
        // text= / xpath= / CSS 都只在主文档里解析（子 frame 的文本定位没有 ref 表可依）
        _ => None,
    }
}
