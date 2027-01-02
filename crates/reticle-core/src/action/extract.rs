//! `reticle extract table|meta`：结构化表格（含 colspan/rowspan 展开 + CSV）与元数据（JSON-LD/OG/Meta）抽取（0.11.0 Wave 3）。

use super::*;
use crate::cdp::CdpClient;
use crate::error::{AbError, Result};
use serde_json::{json, Value};

const EXTRACT_JS: &str = include_str!("extract.js");

/// 抽取结果（`table` 或 `meta`）。
#[derive(Debug, Clone)]
pub struct ExtractOutcome {
    pub kind: String,
    pub json: Value,
    pub csv: Option<String>,
    pub human: String,
}

/// 抽取页面表格（支持 `--root`、`--index`、`--format json|csv`）或页面元数据（JSON-LD / OpenGraph / Twitter / Meta）。
pub async fn extract(
    client: &CdpClient,
    kind: &str,
    root: Option<&Target>,
    expect_doc: Option<&str>,
    index: Option<usize>,
    format: &str,
) -> Result<ExtractOutcome> {
    extract_inner(client, None, kind, root, expect_doc, index, format).await
}

/// 子 frame 内的 `extract`（当 `--root @ref` 落在 iframe/OOPIF 时调用）。
pub async fn extract_in_frame(
    client: &CdpClient,
    frame_id: &str,
    kind: &str,
    root: Option<&Target>,
    index: Option<usize>,
    format: &str,
) -> Result<ExtractOutcome> {
    extract_inner(client, Some(frame_id), kind, root, None, index, format).await
}

async fn extract_inner(
    client: &CdpClient,
    frame_id: Option<&str>,
    kind: &str,
    root: Option<&Target>,
    expect_doc: Option<&str>,
    index: Option<usize>,
    format: &str,
) -> Result<ExtractOutcome> {
    let kind_norm = kind.trim().to_ascii_lowercase();
    if kind_norm != "table" && kind_norm != "meta" {
        return Err(AbError::BadArg(format!(
            "extract 只支持 table 或 meta，收到: {kind}"
        )));
    }
    let fmt_norm = format.trim().to_ascii_lowercase();
    if fmt_norm != "json" && fmt_norm != "csv" {
        return Err(AbError::BadArg(format!(
            "extract --format 只支持 json 或 csv，收到: {format}"
        )));
    }
    if kind_norm == "meta" && fmt_norm == "csv" {
        return Err(AbError::BadArg(
            "extract meta 只支持 --format json（csv 仅适用于 table）".to_string(),
        ));
    }

    if frame_id.is_none() {
        ensure_query_api(client).await?;
    }
    let spec = match root {
        Some(t) => target_spec(t),
        None => "null".to_string(),
    };
    let expect = match expect_doc {
        Some(doc) => serde_json::to_string(&json!({ "docId": doc }))?,
        None => "null".to_string(),
    };
    let js = EXTRACT_JS
        .replace("/*KIND*/", &serde_json::to_string(&kind_norm)?)
        .replace("/*ROOT*/", &spec)
        .replace("/*EXPECT_DOC*/", &expect);
    let value = match frame_id {
        Some(fid) => crate::snapshot::frames::eval_in_frame(client, fid, &js).await?,
        None => client.evaluate_isolated(&js).await?,
    };
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        if let Some(target) = root {
            return Err(to_error(&value, "extract", target));
        }
        let reason = value
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("extract-failed");
        let hint = value.get("hint").and_then(Value::as_str).unwrap_or("");
        return Err(if reason == "bad-selector" {
            AbError::BadArg(format!("extract root 非法: {hint}"))
        } else {
            AbError::ElementNotFound(format!("extract 失败: {reason} {hint}"))
        });
    }

    if kind_norm == "meta" {
        let title = value.get("title").and_then(Value::as_str).unwrap_or("");
        let url = value.get("url").and_then(Value::as_str).unwrap_or("");
        let og_n = value
            .get("open_graph")
            .and_then(Value::as_object)
            .map(|m| m.len())
            .unwrap_or(0);
        let ld_n = value
            .get("json_ld")
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0);
        let meta_n = value
            .get("meta")
            .and_then(Value::as_object)
            .map(|m| m.len())
            .unwrap_or(0);
        let human = format!(
            "META  {title} ({url})\n  meta={meta_n} · open_graph={og_n} · json_ld={ld_n}\n{}",
            serde_json::to_string_pretty(&value).unwrap_or_default()
        );
        return Ok(ExtractOutcome {
            kind: kind_norm,
            json: value,
            csv: None,
            human,
        });
    }

    // kind == "table"
    let all_tables = value
        .get("tables")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let selected: Vec<Value> = match index {
        Some(idx) => {
            let tbl = all_tables.get(idx).cloned().ok_or_else(|| {
                AbError::ElementNotFound(format!(
                    "表格序号 {idx} 越界（共找到 {} 张表格，0-based）",
                    all_tables.len()
                ))
            })?;
            vec![tbl]
        }
        None => all_tables,
    };

    // 多张表且未指定 --index 时全部输出（表间空一行，不静默丢弃 #1..N）；单表保持纯 RFC-4180 CSV。
    let csv_text = if fmt_norm == "csv" {
        selected
            .iter()
            .map(table_to_csv)
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        String::new()
    };

    let payload = json!({
        "ok": true,
        "kind": "table",
        "url": value.get("url").cloned().unwrap_or(json!("")),
        "title": value.get("title").cloned().unwrap_or(json!("")),
        "count": selected.len(),
        "tables": selected,
    });

    let human = if fmt_norm == "csv" {
        csv_text.clone()
    } else if selected.is_empty() {
        "TABLES  0 张表格".to_string()
    } else {
        let mut lines = vec![format!("TABLES  {} 张表格", selected.len())];
        for t in &selected {
            let idx = t["index"].as_u64().unwrap_or(0);
            let rows = t["row_count"].as_u64().unwrap_or(0);
            let cols = t["col_count"].as_u64().unwrap_or(0);
            let headers: Vec<&str> = t["headers"]
                .as_array()
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            lines.push(format!(
                "  #{idx}  {rows}×{cols}  [{}]",
                headers.join(" | ")
            ));
        }
        lines.join("\n")
    };

    Ok(ExtractOutcome {
        kind: kind_norm,
        json: payload,
        csv: if fmt_norm == "csv" {
            Some(csv_text)
        } else {
            None
        },
        human,
    })
}

/// RFC-4180 CSV 编码（转义逗号、双引号、换行）。
pub fn table_to_csv(table: &Value) -> String {
    let mut out = String::new();
    let push_row = |buf: &mut String, cells: &[&str]| {
        for (i, cell) in cells.iter().enumerate() {
            if i > 0 {
                buf.push(',');
            }
            if cell.contains(',')
                || cell.contains('"')
                || cell.contains('\n')
                || cell.contains('\r')
            {
                buf.push('"');
                buf.push_str(&cell.replace('"', "\"\""));
                buf.push('"');
            } else {
                buf.push_str(cell);
            }
        }
        buf.push('\n');
    };
    if let Some(headers) = table.get("headers").and_then(Value::as_array) {
        let hs: Vec<&str> = headers.iter().map(|v| v.as_str().unwrap_or("")).collect();
        if !hs.is_empty() {
            push_row(&mut out, &hs);
        }
    }
    if let Some(rows) = table.get("rows").and_then(Value::as_array) {
        for row in rows {
            if let Some(cells) = row.as_array() {
                let cs: Vec<&str> = cells.iter().map(|v| v.as_str().unwrap_or("")).collect();
                push_row(&mut out, &cs);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_escapes_commas_quotes_and_newlines() {
        let tbl = json!({
            "headers": ["Name", "Note"],
            "rows": [
                ["Alice, PhD", "Said \"hi\""],
                ["Bob", "line1\nline2"]
            ]
        });
        let csv = table_to_csv(&tbl);
        assert_eq!(
            csv,
            "Name,Note\n\"Alice, PhD\",\"Said \"\"hi\"\"\"\nBob,\"line1\nline2\"\n"
        );
    }
}
