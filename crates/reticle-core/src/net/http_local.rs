//! 零依赖本机/局域网 HTTP/1.1 客户端（0.11.0 Wave 1：替代 `reqwest`）。
//!
//! 只服务 reticle 自己的几处需求：CDP `/json/version` 探测（loopback / 局域网）、
//! 以及 CLI / GUI → 常驻 `serve` 的 JSON 转发。只用 `tokio::net::TcpStream`：
//! - 支持 GET/POST 与任意自定义头（如 `X-DevTools-Auth-Token`、`Authorization`）；
//! - 增量读取：头齐后按 `Content-Length` 精确截断、`Transfer-Encoding: chunked`
//!   增量状态机解到终止块即返回（**不等 EOF**，防 O(N²) 重解与整数溢出）；
//! - 响应头上限 64 KiB、正文上限 64 MiB；IPv6 自动为 `Host` 头加 `[...]`；
//! - 整次交互包在 `timeout` 内；**不读任何代理环境变量**。

use std::io::{Error, ErrorKind};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

/// 一次 HTTP 响应（正文为原始字节）。
#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// 按 UTF-8（有损）解正文。
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// 发一次 HTTP/1.1 请求（`Connection: close`），返回状态码与正文。
pub async fn request(
    host: &str,
    port: u16,
    method: &str,
    path: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout: Duration,
) -> std::io::Result<HttpResponse> {
    let bare = bare_host(host);
    validate_request_parts(bare, method, path, headers)?;
    let fut = exchange(bare, port, method, path, headers, body);
    match tokio::time::timeout(timeout, fut).await {
        Ok(r) => r,
        Err(_) => Err(Error::new(
            ErrorKind::TimedOut,
            format!(
                "{method} http://{}{path} 超时（{} ms）",
                format_host_header(bare, port),
                timeout.as_millis()
            ),
        )),
    }
}

fn bare_host(host: &str) -> &str {
    host.trim().trim_start_matches('[').trim_end_matches(']')
}

/// RFC 9110 §7.2：IPv6 字面量在 Host 头必须带 `[...]`。
pub(crate) fn format_host_header(bare: &str, port: u16) -> String {
    if bare.contains(':') {
        format!("[{bare}]:{port}")
    } else {
        format!("{bare}:{port}")
    }
}

fn has_ctl_or_crlf(s: &str) -> bool {
    s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

fn validate_request_parts(
    bare: &str,
    method: &str,
    path: &str,
    headers: &[(String, String)],
) -> std::io::Result<()> {
    if bare.is_empty() || has_ctl_or_crlf(bare) {
        return Err(Error::new(ErrorKind::InvalidInput, "非法的 HTTP host"));
    }
    if method.is_empty()
        || !method
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(Error::new(ErrorKind::InvalidInput, "非法的 HTTP method"));
    }
    if path.is_empty() || !path.starts_with('/') || has_ctl_or_crlf(path) || path.contains(' ') {
        return Err(Error::new(ErrorKind::InvalidInput, "非法的 HTTP path"));
    }
    for (k, v) in headers {
        if k.is_empty() || has_ctl_or_crlf(k) || k.contains(':') || has_ctl_or_crlf(v) {
            return Err(Error::new(ErrorKind::InvalidInput, "非法的 HTTP header"));
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum BodyMode {
    Empty,
    Length(usize),
    Chunked,
    Eof,
}

/// 解析响应头（不含结尾空行）：返回 (状态码, 正文长度, 是否 chunked)。
fn parse_head(head: &str) -> std::io::Result<(u16, Option<usize>, bool)> {
    let mut lines = head.lines();
    let status: u16 = lines
        .next()
        .and_then(|l| {
            let mut parts = l.split_whitespace();
            let proto = parts.next()?;
            if !proto.starts_with("HTTP/") {
                return None;
            }
            parts.next()?.parse().ok()
        })
        .ok_or_else(|| Error::new(ErrorKind::InvalidData, "坏状态行"))?;
    let mut chunked = false;
    let mut length: Option<usize> = None;
    for line in lines {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        match key.as_str() {
            "content-length" => {
                let parsed: usize = value
                    .parse()
                    .map_err(|_| Error::new(ErrorKind::InvalidData, "非法 Content-Length"))?;
                if parsed > MAX_BODY_BYTES {
                    return Err(Error::new(
                        ErrorKind::InvalidData,
                        format!("Content-Length 超过 {} B 上限", MAX_BODY_BYTES),
                    ));
                }
                if let Some(prev) = length {
                    if prev != parsed {
                        return Err(Error::new(
                            ErrorKind::InvalidData,
                            "冲突的重复 Content-Length",
                        ));
                    }
                }
                length = Some(parsed);
            }
            "transfer-encoding" if value.to_ascii_lowercase().contains("chunked") => {
                chunked = true;
            }
            _ => {}
        }
    }
    Ok((status, length, chunked))
}

/// 增量 chunked 解码器：保存游标与已解出正文，避免每次读 8KB 从 0 重解（O(N²)），
/// 同时防算术溢出、校验 chunk 尾 `\r\n`、遇非法长度立刻报错。
struct ChunkedDecoder {
    cursor: usize,
    out: Vec<u8>,
}

impl ChunkedDecoder {
    fn new(start: usize) -> Self {
        Self {
            cursor: start,
            out: Vec::new(),
        }
    }

    /// 尝试消费 `raw[self.cursor..]`：完成返回 `Ok(true)`，缺字节返回 `Ok(false)`，格式错返回 `Err`。
    fn feed(&mut self, raw: &[u8]) -> std::io::Result<bool> {
        loop {
            let rest = &raw[self.cursor..];
            let Some(pos) = rest.windows(2).position(|w| w == b"\r\n") else {
                if rest.len() > 256 {
                    return Err(Error::new(ErrorKind::InvalidData, "chunk 长度行过长"));
                }
                return Ok(false);
            };
            let size_raw = std::str::from_utf8(&rest[..pos])
                .map_err(|_| Error::new(ErrorKind::InvalidData, "chunk 长度行非 UTF-8"))?;
            let hex = size_raw.split(';').next().unwrap_or("").trim();
            if hex.is_empty() || hex.len() > 16 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Error::new(
                    ErrorKind::InvalidData,
                    format!("非法 chunk 长度: {hex:?}"),
                ));
            }
            let size = usize::from_str_radix(hex, 16)
                .map_err(|_| Error::new(ErrorKind::InvalidData, "chunk 长度溢出"))?;
            let after_size = self
                .cursor
                .checked_add(pos)
                .and_then(|v| v.checked_add(2))
                .ok_or_else(|| Error::new(ErrorKind::InvalidData, "chunk 偏移溢出"))?;
            if size == 0 {
                let tail = &raw[after_size..];
                if tail.starts_with(b"\r\n") {
                    self.cursor = after_size + 2;
                    return Ok(true);
                }
                if let Some(end) = tail.windows(4).position(|w| w == b"\r\n\r\n") {
                    self.cursor = after_size + end + 4;
                    return Ok(true);
                }
                if tail.len() > MAX_HEADER_BYTES {
                    return Err(Error::new(ErrorKind::InvalidData, "chunk trailer 过长"));
                }
                return Ok(false);
            }
            let new_total = self
                .out
                .len()
                .checked_add(size)
                .ok_or_else(|| Error::new(ErrorKind::InvalidData, "chunk 总长溢出"))?;
            if new_total > MAX_BODY_BYTES {
                return Err(Error::new(ErrorKind::InvalidData, "chunk 正文超过上限"));
            }
            let need = size
                .checked_add(2)
                .ok_or_else(|| Error::new(ErrorKind::InvalidData, "chunk 长度溢出"))?;
            let avail = &raw[after_size..];
            if avail.len() < need {
                return Ok(false);
            }
            if &avail[size..size + 2] != b"\r\n" {
                return Err(Error::new(ErrorKind::InvalidData, "chunk 缺少结尾 CRLF"));
            }
            self.out.extend_from_slice(&avail[..size]);
            self.cursor = after_size + need;
        }
    }
}

fn find_header_end(buf: &[u8], from: usize) -> Option<usize> {
    let start = from.saturating_sub(3);
    buf[start..]
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|off| start + off)
}

async fn exchange(
    bare: &str,
    port: u16,
    method: &str,
    path: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
) -> std::io::Result<HttpResponse> {
    let mut stream = tokio::net::TcpStream::connect((bare, port)).await?;
    let _ = stream.set_nodelay(true);
    let host_hdr = format_host_header(bare, port);
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {host_hdr}\r\nConnection: close\r\n");
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        head.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    if let Some(b) = body {
        stream.write_all(b).await?;
    }
    stream.flush().await?;

    let is_head_req = method.eq_ignore_ascii_case("HEAD");
    let mut raw: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    let mut status: Option<u16> = None;
    let mut head_offset: usize = 0;
    let mut scan_from: usize = 0;
    let mut body_start: usize = 0;
    let mut mode: Option<BodyMode> = None;
    let mut chunker: Option<ChunkedDecoder> = None;

    loop {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        let prev_len = raw.len();
        raw.extend_from_slice(&buf[..n]);
        if raw.len() > MAX_HEADER_BYTES + MAX_BODY_BYTES + 16 * 1024 * 1024 {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "原始 HTTP 响应缓冲超过上限",
            ));
        }

        while mode.is_none() {
            let search_from = scan_from.max(prev_len);
            if let Some(pos) = find_header_end(&raw, search_from.max(head_offset + 3)) {
                if pos - head_offset > MAX_HEADER_BYTES {
                    return Err(Error::new(ErrorKind::InvalidData, "响应头超过 64 KiB 上限"));
                }
                let head_str = String::from_utf8_lossy(&raw[head_offset..pos]).to_string();
                let (st, length, chunked) = parse_head(&head_str)?;
                let next_start = pos + 4;
                // 跳过 1xx 临时响应（如 100 Continue），继续读最终响应头。
                if (100..200).contains(&st) && st != 101 {
                    head_offset = next_start;
                    scan_from = next_start;
                    continue;
                }
                status = Some(st);
                body_start = next_start;
                mode = Some(if is_head_req || st == 204 || st == 304 {
                    BodyMode::Empty
                } else if chunked {
                    chunker = Some(ChunkedDecoder::new(body_start));
                    BodyMode::Chunked
                } else if let Some(l) = length {
                    BodyMode::Length(l)
                } else {
                    BodyMode::Eof
                });
            } else {
                if raw.len() - head_offset > MAX_HEADER_BYTES {
                    return Err(Error::new(ErrorKind::InvalidData, "响应头超过 64 KiB 上限"));
                }
                break;
            }
        }

        if let Some(m) = mode {
            match m {
                BodyMode::Empty => {
                    return Ok(HttpResponse {
                        status: status.unwrap_or(0),
                        body: Vec::new(),
                    });
                }
                BodyMode::Length(l) => {
                    let body_now = &raw[body_start..];
                    if body_now.len() >= l {
                        return Ok(HttpResponse {
                            status: status.unwrap_or(0),
                            body: body_now[..l].to_vec(),
                        });
                    }
                }
                BodyMode::Chunked => {
                    let dec = chunker.as_mut().expect("chunker initialized");
                    if dec.feed(&raw)? {
                        return Ok(HttpResponse {
                            status: status.unwrap_or(0),
                            body: std::mem::take(&mut dec.out),
                        });
                    }
                }
                BodyMode::Eof => {
                    if raw.len() - body_start > MAX_BODY_BYTES {
                        return Err(Error::new(ErrorKind::InvalidData, "响应体超过 64 MiB 上限"));
                    }
                }
            }
        }
    }

    // EOF 路径：缺头、提前截断均明确报错；仅 BodyMode::Eof 正常收口。
    let Some(m) = mode else {
        return Err(Error::new(ErrorKind::UnexpectedEof, "响应缺少头部结束"));
    };
    let st = status.unwrap_or(0);
    match m {
        BodyMode::Empty => Ok(HttpResponse {
            status: st,
            body: Vec::new(),
        }),
        BodyMode::Eof => Ok(HttpResponse {
            status: st,
            body: raw[body_start..].to_vec(),
        }),
        BodyMode::Length(l) => {
            let body_now = &raw[body_start..];
            if body_now.len() >= l {
                Ok(HttpResponse {
                    status: st,
                    body: body_now[..l].to_vec(),
                })
            } else {
                Err(Error::new(
                    ErrorKind::UnexpectedEof,
                    format!("响应被截断：期望 {l} B，实际 {} B", body_now.len()),
                ))
            }
        }
        BodyMode::Chunked => {
            let dec = chunker.as_mut().expect("chunker initialized");
            if dec.feed(&raw)? {
                Ok(HttpResponse {
                    status: st,
                    body: std::mem::take(&mut dec.out),
                })
            } else {
                Err(Error::new(
                    ErrorKind::UnexpectedEof,
                    "chunked 响应提前截断（缺少终止块）",
                ))
            }
        }
    }
}

/// 解析完整 HTTP/1.1 响应字节（头 + 正文）——供单测与离线解析使用。
pub fn parse_response(raw: &[u8]) -> std::io::Result<HttpResponse> {
    let mut offset = 0usize;
    loop {
        let pos = find_header_end(raw, offset + 3)
            .ok_or_else(|| Error::new(ErrorKind::InvalidData, "响应缺少头部结束"))?;
        if pos - offset > MAX_HEADER_BYTES {
            return Err(Error::new(ErrorKind::InvalidData, "响应头超过 64 KiB 上限"));
        }
        let head = String::from_utf8_lossy(&raw[offset..pos]).to_string();
        let (status, length, chunked) = parse_head(&head)?;
        let body_start = pos + 4;
        if (100..200).contains(&status) && status != 101 {
            offset = body_start;
            continue;
        }
        if status == 204 || status == 304 {
            return Ok(HttpResponse {
                status,
                body: Vec::new(),
            });
        }
        let body = if chunked {
            let mut dec = ChunkedDecoder::new(body_start);
            if !dec.feed(raw)? {
                return Err(Error::new(
                    ErrorKind::UnexpectedEof,
                    "chunked 响应缺少终止块",
                ));
            }
            dec.out
        } else if let Some(n) = length {
            let slice = &raw[body_start..];
            if slice.len() < n {
                return Err(Error::new(
                    ErrorKind::UnexpectedEof,
                    format!("响应被截断：期望 {n} B，实际 {} B", slice.len()),
                ));
            }
            slice[..n].to_vec()
        } else {
            raw[body_start..].to_vec()
        };
        return Ok(HttpResponse { status, body });
    }
}

#[cfg(test)]
#[path = "http_local_tests.rs"]
mod tests;
