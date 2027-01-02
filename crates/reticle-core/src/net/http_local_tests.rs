use super::{format_host_header, parse_response, HttpResponse};

fn text(raw: &[u8]) -> (u16, String) {
    let r: HttpResponse = parse_response(raw).unwrap_or_else(|e| panic!("解析失败: {e}"));
    (r.status, r.text())
}

#[test]
fn parse_content_length() {
    let (s, b) = text(
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 7\r\n\r\n{\"a\":1}",
    );
    assert_eq!((s, b.as_str()), (200, "{\"a\":1}"));
}

#[test]
fn parse_chunked_multiple_chunks() {
    let (s, b) = text(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\nhello \r\n5\r\nworld\r\n0\r\n\r\n",
    );
    assert_eq!((s, b.as_str()), (200, "hello world"));
}

#[test]
fn parse_lowercase_and_extra_headers() {
    let (s, b) =
        text(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length:   2\r\nx-note: a: b\r\n\r\nno");
    assert_eq!((s, b.as_str()), (503, "no"));
}

#[test]
fn parse_missing_header_terminator_is_error() {
    assert!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n").is_err());
}

#[test]
fn parse_bad_status_line_is_error() {
    assert!(parse_response(b"NOT-HTTP\r\nContent-Length: 0\r\n\r\n").is_err());
}

#[test]
fn truncated_content_length_returns_err() {
    assert!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc").is_err());
}

#[test]
fn malformed_overflow_chunk_returns_err_not_panic() {
    let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nfffffffffffffffe\r\nhello";
    assert!(parse_response(raw).is_err());
}

#[test]
fn malformed_hex_and_missing_chunk_crlf_return_err() {
    assert!(
        parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\nhi").is_err()
    );
    assert!(parse_response(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhelloXX0\r\n\r\n"
    )
    .is_err());
}

#[test]
fn chunked_extensions_and_trailers_ignored() {
    let (_, b) = text(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;ext=1\r\nhello\r\n0\r\nX-Trailer: v\r\n\r\n",
    );
    assert_eq!(b, "hello");
}

#[test]
fn ipv6_host_header_is_bracketed() {
    assert_eq!(format_host_header("::1", 9222), "[::1]:9222");
    assert_eq!(format_host_header("127.0.0.1", 9222), "127.0.0.1:9222");
}

#[test]
fn interim_100_and_204_handled() {
    let (s, b) = text(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n");
    assert_eq!((s, b.as_str()), (204, ""));
}

#[test]
fn eof_body_without_length_or_chunked() {
    let (s, b) = text(b"HTTP/1.0 200 OK\r\n\r\nraw-tail");
    assert_eq!((s, b.as_str()), (200, "raw-tail"));
}

#[tokio::test]
async fn crlf_injection_rejected() {
    let r = super::request(
        "127.0.0.1",
        9,
        "GET",
        "/ok\r\nX-Injected: 1",
        &[],
        None,
        std::time::Duration::from_secs(1),
    )
    .await;
    assert!(r.is_err());
}

#[tokio::test]
async fn roundtrip_with_header_and_body() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 4096];
        let n = s.read(&mut buf).await.unwrap();
        let req = String::from_utf8_lossy(&buf[..n]).to_string();
        let ok = req.starts_with("POST /x HTTP/1.1")
            && req.contains("X-DevTools-Auth-Token: abc")
            && req.ends_with("hi");
        let body = if ok { "OK" } else { "BAD" };
        let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{body}");
        s.write_all(resp.as_bytes()).await.unwrap();
    });
    let headers = vec![("X-DevTools-Auth-Token".to_string(), "abc".to_string())];
    let r = super::request(
        "127.0.0.1",
        port,
        "POST",
        "/x",
        &headers,
        Some(b"hi"),
        std::time::Duration::from_secs(3),
    )
    .await
    .unwrap();
    assert_eq!((r.status, r.text().as_str()), (200, "OK"));
    srv.await.unwrap();
}

#[tokio::test]
async fn content_length_returns_without_waiting_for_eof() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut b = vec![0u8; 1024];
        let _ = s.read(&mut b).await;
        let body = "{\"webSocketDebuggerUrl\":\"ws://x\"}";
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        s.write_all(resp.as_bytes()).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        drop(s);
    });
    let started = std::time::Instant::now();
    let r = super::request(
        "127.0.0.1",
        port,
        "GET",
        "/json/version",
        &[],
        None,
        std::time::Duration::from_secs(2),
    )
    .await
    .expect("Content-Length 完整后应立即返回，不能等到超时");
    assert_eq!(r.status, 200);
    assert!(r.text().contains("webSocketDebuggerUrl"));
    assert!(started.elapsed() < std::time::Duration::from_millis(1500));
    srv.abort();
}

#[tokio::test]
async fn chunked_returns_and_malformed_fails_fast() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv = tokio::spawn(async move {
        let (mut s, _) = listener.accept().await.unwrap();
        let mut b = vec![0u8; 1024];
        let _ = s.read(&mut b).await;
        let resp = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
        s.write_all(resp.as_bytes()).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    });
    let r = super::request(
        "127.0.0.1",
        port,
        "GET",
        "/x",
        &[],
        None,
        std::time::Duration::from_secs(2),
    )
    .await
    .expect("chunked 终止块到达后应立即返回");
    assert_eq!(r.text(), "hello");
    srv.abort();

    let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port2 = listener2.local_addr().unwrap().port();
    let srv2 = tokio::spawn(async move {
        let (mut s, _) = listener2.accept().await.unwrap();
        let mut b = vec![0u8; 1024];
        let _ = s.read(&mut b).await;
        let resp = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nNOTHEX\r\nabc";
        s.write_all(resp.as_bytes()).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    });
    let started = std::time::Instant::now();
    let r2 = super::request(
        "127.0.0.1",
        port2,
        "GET",
        "/bad",
        &[],
        None,
        std::time::Duration::from_secs(2),
    )
    .await;
    assert!(r2.is_err());
    assert!(started.elapsed() < std::time::Duration::from_millis(1000));
    srv2.abort();
}
