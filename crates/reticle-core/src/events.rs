//! 事件环形缓冲（observe v2）。
//!
//! 动作期抓到的 network / console / page-error 会落到
//! `%LOCALAPPDATA%\reticle\spaces\<space>.events.jsonl`，供独立命令读取：
//!
//! ```text
//! reticle network [--failed] [--count] [--clear] [--limit N] [--id N]
//! reticle console | reticle errors
//! reticle har -o out.har
//! ```
//!
//! 设计约束：
//! - 每个 Space 一个文件，最多 [`CAP`] 条（按行裁旧），文件是 JSONL，一行一个事件；
//! - `seq` 单调递增（跨进程也是：取文件里最大 seq + 1），`ts` 是毫秒时间戳；
//! - 写盘用「临时文件 + rename」，读者永远看不到半行。

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::paths;

/// 每个 Space 最多保留多少条事件。
pub const CAP: usize = 1000;

/// 事件文件路径：`spaces\<space>.events.jsonl`。
pub fn store_path(space: &str) -> PathBuf {
    paths::spaces_dir().join(format!("{}.events.jsonl", sanitize(space)))
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// 当前毫秒时间戳。
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn read_lines(path: &PathBuf) -> Vec<String> {
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter(|l| !l.trim().is_empty())
        .collect()
}

fn io_err(msg: impl std::fmt::Display) -> std::io::Error {
    std::io::Error::other(msg.to_string())
}

/// 追加一批事件（自动补 `seq` / `ts`，超出 [`CAP`] 裁掉最旧的）。
///
/// 返回写入后文件里的总条数。
pub fn append(space: &str, entries: Vec<Value>) -> std::io::Result<usize> {
    append_at(&store_path(space), entries)
}

/// 同 [`append`]，但直接给文件路径（测试/自定义目录用，不受环境变量影响）。
pub fn append_at(path: &std::path::Path, entries: Vec<Value>) -> std::io::Result<usize> {
    if entries.is_empty() {
        return Ok(count_at(path).unwrap_or(0));
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let path = path.to_path_buf();
    let mut lines = read_lines(&path);
    let base = lines
        .iter()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| v.get("seq").and_then(Value::as_u64))
        .max()
        .unwrap_or(0)
        + 1;
    let ts = now_ms();
    for (offset, entry) in entries.into_iter().enumerate() {
        let mut entry = entry;
        if let Some(obj) = entry.as_object_mut() {
            obj.insert("seq".to_string(), json!(base + offset as u64));
            obj.entry("ts").or_insert(json!(ts));
        }
        lines.push(serde_json::to_string(&entry).map_err(io_err)?);
    }
    if lines.len() > CAP {
        lines.drain(0..lines.len() - CAP);
    }
    // 临时文件 + rename：读者不会看到半行。
    let tmp = path.with_extension("jsonl.tmp");
    {
        let mut file = fs::File::create(&tmp)?;
        for line in &lines {
            writeln!(file, "{line}")?;
        }
        file.sync_all()?;
    }
    fs::rename(&tmp, &path)?;
    Ok(lines.len())
}

/// 读事件（旧的在前），`kind` 过滤（`network` / `console` / `error`）。
pub fn read(space: &str, kind: Option<&str>, limit: usize) -> std::io::Result<Vec<Value>> {
    read_at(&store_path(space), kind, limit)
}

/// 同 [`read`]，直接给文件路径。
pub fn read_at(
    path: &std::path::Path,
    kind: Option<&str>,
    limit: usize,
) -> std::io::Result<Vec<Value>> {
    let lines = read_lines(&path.to_path_buf());
    let mut out: Vec<Value> = lines
        .iter()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| match kind {
            None => true,
            Some(k) => v.get("kind").and_then(Value::as_str) == Some(k),
        })
        .collect();
    if out.len() > limit {
        out.drain(0..out.len() - limit);
    }
    Ok(out)
}

/// 条数（只读，不解析内容）。
pub fn count(space: &str) -> std::io::Result<usize> {
    count_at(&store_path(space))
}

/// 同 [`count`]，直接给文件路径。
pub fn count_at(path: &std::path::Path) -> std::io::Result<usize> {
    Ok(read_lines(&path.to_path_buf()).len())
}

/// 清空。
pub fn clear(space: &str) -> std::io::Result<()> {
    clear_at(&store_path(space))
}

/// 同 [`clear`]，直接给文件路径。
pub fn clear_at(path: &std::path::Path) -> std::io::Result<()> {
    if path.exists() {
        fs::remove_file(path)?;
    }
    Ok(())
}

/// 统一的网络失败判定（CLI `network --failed` / MCP `observe_query` & `observe_summary` / GUI 事件流共用）：
/// 被取消的请求（`canceled:true`）不算失败，哪怕记录里还带着 `error`。
pub fn is_network_failed(e: &Value) -> bool {
    if e.get("canceled").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    e.get("error").is_some()
        || e.get("status")
            .and_then(Value::as_u64)
            .is_some_and(|s| s >= 400)
}

/// 把 network 事件转成 HAR 1.2（只带必要字段，能被 Chrome DevTools 导入）。
pub fn to_har(events: &[Value]) -> Value {
    let entries: Vec<Value> = events
        .iter()
        .filter(|e| e.get("kind").and_then(Value::as_str) == Some("network"))
        .map(|e| {
            let url = e.get("url").and_then(Value::as_str).unwrap_or_default();
            let method = e.get("method").and_then(Value::as_str).unwrap_or("GET");
            let status = e.get("status").and_then(Value::as_u64).unwrap_or(0);
            let ms = e.get("ms").and_then(Value::as_u64).unwrap_or(0);
            let ts = e.get("ts").and_then(Value::as_u64).unwrap_or(0);
            json!({
                "startedDateTime": iso8601(ts),
                "time": ms,
                "request": {
                    "method": method,
                    "url": url,
                    "httpVersion": "HTTP/1.1",
                    "headers": headers_list(e.get("request_headers")),
                    "queryString": [],
                    "cookies": [],
                    "headersSize": -1,
                    "bodySize": -1,
                },
                "response": {
                    "status": status,
                    "statusText": "",
                    "httpVersion": "HTTP/1.1",
                    "headers": headers_list(e.get("response_headers")),
                    "cookies": [],
                    "content": {
                        "size": 0,
                        "mimeType": e.get("mime").and_then(Value::as_str).unwrap_or(""),
                    },
                    "redirectURL": "",
                    "headersSize": -1,
                    "bodySize": -1,
                },
                "cache": {},
                "timings": {"send": 0, "wait": ms, "receive": 0},
            })
        })
        .collect();
    json!({
        "log": {
            "version": "1.2",
            "creator": {"name": "reticle", "version": crate::VERSION},
            "entries": entries,
        }
    })
}

fn headers_list(value: Option<&Value>) -> Vec<Value> {
    value
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .map(|(k, v)| json!({"name": k, "value": v.as_str().unwrap_or_default()}))
                .collect()
        })
        .unwrap_or_default()
}

/// 毫秒时间戳 → ISO8601（UTC，秒级精度就够 HAR 用）。
fn iso8601(ms: u64) -> String {
    if ms == 0 {
        return "1970-01-01T00:00:00.000Z".to_string();
    }
    let secs = ms / 1000;
    let millis = ms % 1000;
    // 公历换算（Howard Hinnant 的 civil_from_days）
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}.{millis:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_file() -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "reticle-events-{}-{}-{}.jsonl",
            std::process::id(),
            now_ms(),
            N.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn append_read_clear_and_seq() {
        let path = tmp_file();
        append_at(
            &path,
            vec![
                json!({"kind":"network","url":"https://a/","status":200}),
                json!({"kind":"console","level":"error","text":"boom"}),
            ],
        )
        .unwrap();
        let all = read_at(&path, None, 100).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0]["seq"], json!(1));
        assert_eq!(all[1]["seq"], json!(2));
        assert!(all[0]["ts"].as_u64().unwrap() > 0);
        let nets = read_at(&path, Some("network"), 100).unwrap();
        assert_eq!(nets.len(), 1);
        clear_at(&path).unwrap();
        assert_eq!(count_at(&path).unwrap(), 0);
    }

    #[test]
    fn ring_keeps_last_cap() {
        let path = tmp_file();
        let batch: Vec<Value> = (0..CAP + 25)
            .map(|i| json!({"kind":"console","level":"log","text":format!("{i}")}))
            .collect();
        append_at(&path, batch).unwrap();
        assert_eq!(count_at(&path).unwrap(), CAP);
        let all = read_at(&path, None, CAP * 2).unwrap();
        assert_eq!(all[0]["text"], json!("25"));
        assert_eq!(all[CAP - 1]["text"], json!(format!("{}", CAP + 24)));
        clear_at(&path).unwrap();
    }

    #[test]
    fn har_has_entries() {
        let events = vec![json!({
            "kind":"network","method":"GET","url":"https://example.com/",
            "status":200,"mime":"text/html","ms":42,"ts":1_700_000_000_000u64,
            "request_headers":{"accept":"*/*"},
        })];
        let har = to_har(&events);
        assert_eq!(har["log"]["version"], json!("1.2"));
        assert_eq!(har["log"]["entries"][0]["request"]["method"], json!("GET"));
        assert_eq!(har["log"]["entries"][0]["response"]["status"], json!(200));
        assert_eq!(har["log"]["entries"][0]["time"], json!(42));
    }

    #[test]
    fn iso8601_known_epoch() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso8601(1_700_000_000_000), "2023-11-14T22:13:20.000Z");
    }

    #[test]
    fn network_failed_excludes_canceled() {
        assert!(!is_network_failed(
            &json!({"kind":"network","error":"net::ERR_ABORTED","canceled":true})
        ));
        assert!(is_network_failed(
            &json!({"kind":"network","error":"net::ERR_NAME_NOT_RESOLVED"})
        ));
        assert!(is_network_failed(&json!({"kind":"network","status":500})));
        assert!(!is_network_failed(&json!({"kind":"network","status":200})));
    }
}
