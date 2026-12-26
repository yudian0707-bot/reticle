use super::*;
use reticle_core::agent::Policy;
use reticle_core::error::Result;
use reticle_core::kernel::LaunchOptions;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};

/// 启动 stdio MCP server，直到 stdin 关闭。
///
/// 并发模型：每个带 id 的请求 `tokio::spawn` 一个任务，响应经同一把 stdout 锁
/// 串行写出；`notifications/cancelled` 会 abort 对应任务并回 `-32800`。
pub async fn serve(
    space: String,
    launch: LaunchOptions,
    policy: Policy,
    opts: McpOptions,
) -> Result<u8> {
    let state = McpState::new(space, launch, policy, opts);
    tracing::info!(space = %state.space, "MCP server 就绪（stdio）");
    let out: Arc<tokio::sync::Mutex<tokio::io::Stdout>> =
        Arc::new(tokio::sync::Mutex::new(tokio::io::stdout()));
    let inflight: Arc<tokio::sync::Mutex<HashMap<String, tokio::task::AbortHandle>>> =
        Arc::new(tokio::sync::Mutex::new(HashMap::new()));
    let mut reader = BufReader::new(tokio::io::stdin());
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line).await?;
        if read == 0 {
            tracing::info!("MCP stdin 关闭，退出");
            return Ok(0);
        }
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                write_json(
                    &out,
                    &rpc_error(Value::Null, -32700, format!("JSON 解析失败: {e}")),
                )
                .await?;
                continue;
            }
        };
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        // 通知：cancelled 要能中止在途请求（其它通知静默）。
        let Some(id) = request.get("id").cloned() else {
            if method == "notifications/cancelled" {
                if let Some(rid) = request.pointer("/params/requestId").cloned() {
                    let handle = inflight.lock().await.remove(&id_key(&rid));
                    if let Some(handle) = handle {
                        handle.abort();
                        write_json(
                            &out,
                            &rpc_error(rid, -32800, "request cancelled".to_string()),
                        )
                        .await?;
                    }
                }
            }
            continue;
        };

        // 不需要会话的快方法：就地返回。
        if let Some(response) = fast_response(&state, &method, &request, &id) {
            write_json(&out, &response).await?;
            continue;
        }

        // tools/call：并发执行；同 Space 的互斥由 SessionPool 的会话锁保证。
        let st = state.clone();
        let out2 = out.clone();
        let inflight2 = inflight.clone();
        let params = request.get("params").cloned();
        let key = id_key(&id);
        let handle = tokio::spawn(async move {
            let response = call_tool(&st, params.as_ref(), id.clone()).await;
            let _ = write_json(&out2, &response).await;
            inflight2.lock().await.remove(&id_key(&id));
        });
        inflight.lock().await.insert(key, handle.abort_handle());
    }
}
