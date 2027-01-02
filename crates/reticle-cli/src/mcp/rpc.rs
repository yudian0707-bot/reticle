use reticle_core::error::{AbError, Result};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;

pub(crate) async fn write_line<W: AsyncWriteExt + Unpin>(out: &mut W, value: &Value) -> Result<()> {
    let text = serde_json::to_string(value)?;
    out.write_all(text.as_bytes()).await?;
    out.write_all(b"\n").await?;
    out.flush().await?;
    Ok(())
}

pub(crate) fn rpc_ok(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": with_server_meta(result)})
}

/// 每个 result 都带 `_meta["io.modelcontextprotocol/serverInfo"]`（规范 SHOULD）。
pub(crate) fn with_server_meta(mut result: Value) -> Value {
    if let Some(obj) = result.as_object_mut() {
        let meta = obj
            .entry("_meta")
            .or_insert_with(|| Value::Object(Default::default()));
        if let Some(meta) = meta.as_object_mut() {
            meta.insert(
                "io.modelcontextprotocol/serverInfo".to_string(),
                json!({"name": "reticle", "version": reticle_core::VERSION}),
            );
        }
    }
    result
}

pub(crate) fn rpc_error(id: Value, code: i64, message: String) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

pub(crate) fn tool_error(err: &AbError) -> Value {
    let body = json!({
        "ok": false,
        "error": err.to_string(),
        "kind": err.kind(),
        "code": err.code(),
        "exit_code": err.exit_code(),
    });
    json!({
        "content": [{"type": "text", "text": serde_json::to_string(&body).unwrap_or_default()}],
        "isError": true,
        "resultType": "complete",
        "structuredContent": body,
    })
}
