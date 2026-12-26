use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use serde_json::json;

/// 处理 JS 对话框（`alert` / `confirm` / `prompt`），用**已经连着**的页面会话。
///
/// 只发 `Page.handleJavaScriptDialog {accept}`：浏览器只把弹框交给「早就 enable 过
/// Page 的会话」，所以这条函数只在会话已经建好（常驻 serve 的缓存会话）时可用 ——
/// 弹框开着时新建会话会卡在 `Page.enable` 上，见 [`crate::space::DialogChannel`]。
/// 没有对话框开着时内核回 `No dialog is showing`：翻成一条说人话的错误（退出码 1）。
pub async fn dialog(client: &CdpClient, accept: bool) -> Result<()> {
    let verb = if accept { "接受" } else { "取消" };
    match client
        .page_call("Page.handleJavaScriptDialog", json!({ "accept": accept }))
        .await
    {
        Ok(_) => Ok(()),
        Err(e) => {
            let text = e.to_string().to_lowercase();
            if text.contains("no dialog") || text.contains("not showing") {
                Err(AbError::Other(format!(
                    "当前没有打开的 JS 对话框，无法{verb}（对话框得由页面自己触发：alert / confirm / prompt；\
                     内核在调试会话全部断开时也会自动撤销它）"
                )))
            } else {
                Err(e)
            }
        }
    }
}
