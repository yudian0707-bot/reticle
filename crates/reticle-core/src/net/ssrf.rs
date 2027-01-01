//! SSRF 防护：内网 / 保留地址 / 云元数据判定（0.10.0 Wave 2 `--block-private-network`）。
//!
//! 三层：字面 IP 判定 · 域名黑名单 · 解析期 DNS 全地址复核（任一命中即拒）。
//! 拒绝统一走 `AbError::Policy`（退出码 5，`kind=blocked`）。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::error::{AbError, Result};

fn v4_blocked(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    match o[0] {
        0 => true,                                      // 0.0.0.0/8
        10 => true,                                     // 10.0.0.0/8
        100 => (64..=127).contains(&o[1]),              // 100.64.0.0/10 CGNAT
        127 => true,                                    // 127.0.0.0/8
        169 => o[1] == 254, // 169.254.0.0/16（含 169.254.169.254 云元数据）
        172 => (16..=31).contains(&o[1]), // 172.16.0.0/12
        192 => o[1] == 0 && o[2] == 0 || (o[1] == 168), // 192.0.0.0/24 · 192.168.0.0/16
        224..=255 => true,  // 224.0.0.0/4 组播 + 240.0.0.0/4 保留/广播
        _ => false,
    }
}

fn v6_blocked(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return v4_blocked(mapped);
    }
    let seg = ip.segments();
    if ip.is_unspecified() || ip.is_loopback() {
        return true; // :: 与 ::1
    }
    if (seg[0] & 0xfe00) == 0xfc00 {
        return true; // fc00::/7 ULA
    }
    if (seg[0] & 0xffc0) == 0xfe80 {
        return true; // fe80::/10 link-local
    }
    if (seg[0] & 0xff00) == 0xff00 {
        return true; // ff00::/8 multicast
    }
    if seg[0] == 0x2001 && seg[1] == 0x0db8 {
        return true; // 2001:db8::/32 文档保留
    }
    false
}

/// 私网 / 保留 / 云元数据 IP 判定（IPv4 + IPv6 + IPv4-mapped 解包复核）。
pub fn is_private_or_reserved(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4_blocked(v4),
        IpAddr::V6(v6) => v6_blocked(v6),
    }
}

/// 主机名黑名单（大小写不敏感）：localhost / *.localhost / metadata / *.internal。
pub fn blocked_hostname(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty() {
        return false;
    }
    if h == "localhost" || h.ends_with(".localhost") {
        return true;
    }
    if h == "metadata" || h == "metadata.google.internal" || h.ends_with(".internal") {
        return true;
    }
    false
}

fn error_for(url: &str, why: &str) -> AbError {
    AbError::Policy(format!(
        "block-private-network: 已拦截 {url} —— {why}（内网/保留地址或本地协议；用 --block-private-network 关闭或换公网地址）"
    ))
}

/// 只接受 http:// / https://；内部初始化需要 `about:blank` 时显式放行。
pub fn check_scheme(url: &str) -> Result<()> {
    let t = url.trim();
    if t.eq_ignore_ascii_case("about:blank") {
        return Ok(());
    }
    let low = t.to_ascii_lowercase();
    if low.starts_with("http://") || low.starts_with("https://") {
        return Ok(());
    }
    let scheme = low.split(':').next().unwrap_or("");
    Err(error_for(
        t,
        &format!("仅允许 http/https（收到 scheme={scheme}）"),
    ))
}

/// 用 WHATWG 解析器（`url` crate）取规范化 host：
/// 反斜杠按 `/` 处理、十进制/十六进制/八进制/短写 IPv4 归一成标准点分十进制、
/// IPv6 去括号、大小写归一。手写字符串切分会被 `http://127.0.0.1:80\@evil.com/`
/// 这类 URL 绕过，这里一律以 WHATWG 结果为准。
pub fn extract_host(url: &str) -> Option<String> {
    let u = url::Url::parse(url.trim()).ok()?;
    let h = u.host_str()?;
    Some(
        h.trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase(),
    )
}

fn check_literal(host: &str, url: &str) -> Result<()> {
    if host.is_empty() {
        return Err(error_for(url, "URL 缺少主机名"));
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_private_or_reserved(ip) {
            return Err(error_for(url, &format!("主机是内网/保留地址 {ip}")));
        }
        return Ok(());
    }
    if blocked_hostname(host) {
        return Err(error_for(url, &format!("主机名 {host} 属本地/内网黑名单")));
    }
    Ok(())
}

/// 同步部分：scheme + 字面 IP / 主机名黑名单（不同步做 DNS）。
pub fn check_url_static(url: &str) -> Result<()> {
    check_scheme(url)?;
    if url.trim().eq_ignore_ascii_case("about:blank") {
        return Ok(());
    }
    let host = extract_host(url).ok_or_else(|| error_for(url, "解析不出主机名"))?;
    check_literal(&host, url)
}

/// 全量校验：静态检查 + DNS 解析期全部地址复核（任一命中私网/保留 → 拒绝）。
///
/// DNS 解析失败按 fail-closed 拒绝：十进制/十六进制/短写 IPv4 在 WHATWG 解析后
/// 已是标准 IPv4（静态层即拦）；真正解析不出的主机名不再放行。
pub async fn check_url(url: &str) -> Result<()> {
    check_url_static(url)?;
    if url.trim().eq_ignore_ascii_case("about:blank") {
        return Ok(());
    }
    let host = extract_host(url).ok_or_else(|| error_for(url, "解析不出主机名"))?;
    if host.parse::<IpAddr>().is_ok() {
        return Ok(()); // 字面 IP 已在静态检查里复核
    }
    let probe_port = url::Url::parse(url.trim())
        .ok()
        .and_then(|u| u.port_or_known_default())
        .unwrap_or(80);
    match tokio::net::lookup_host((host.clone(), probe_port)).await {
        Ok(addrs) => {
            let mut any = false;
            for a in addrs {
                any = true;
                if is_private_or_reserved(a.ip()) {
                    return Err(error_for(
                        url,
                        &format!("DNS 解析到内网/保留地址 {}（防 DNS rebinding）", a.ip()),
                    ));
                }
            }
            if !any {
                return Err(error_for(url, "DNS 没有任何解析结果（fail-closed 拒绝）"));
            }
            Ok(())
        }
        Err(e) => Err(error_for(
            url,
            &format!("DNS 解析失败（fail-closed 拒绝）: {e}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn ipv4_private_ranges() {
        for s in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "10.255.255.255",
            "100.64.0.1",
            "100.127.255.254",
            "127.0.0.1",
            "127.8.8.8",
            "169.254.169.254",
            "169.254.0.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.1",
            "192.168.0.1",
            "192.168.3.2",
            "224.0.0.1",
            "239.255.255.255",
            "240.0.0.1",
            "255.255.255.255",
        ] {
            assert!(is_private_or_reserved(ip(s)), "应拦 {s}");
        }
    }

    #[test]
    fn ipv4_public_allowed() {
        for s in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "100.63.255.255",
            "100.128.0.1",
            "172.15.255.255",
            "172.32.0.1",
            "192.0.1.1",
            "192.169.0.1",
            "11.0.0.1",
        ] {
            assert!(!is_private_or_reserved(ip(s)), "不该拦 {s}");
        }
    }

    #[test]
    fn ipv6_ranges_and_mapped() {
        for s in [
            "::",
            "::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "ff02::1",
            "2001:db8::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:10.0.0.1",
            "::ffff:192.168.1.1",
        ] {
            assert!(is_private_or_reserved(ip(s)), "应拦 {s}");
        }
        for s in [
            "2606:4700:4700::1111",
            "2001:4860:4860::8888",
            "::ffff:8.8.8.8",
        ] {
            assert!(!is_private_or_reserved(ip(s)), "不该拦 {s}");
        }
    }

    #[test]
    fn hostnames_and_schemes() {
        for h in [
            "localhost",
            "LOCALHOST",
            "a.localhost",
            "metadata.google.internal",
            "metadata",
            "svc.internal",
        ] {
            assert!(blocked_hostname(h), "应拦 {h}");
        }
        assert!(!blocked_hostname("example.com"));
        assert!(check_scheme("http://example.com").is_ok());
        assert!(check_scheme("https://example.com").is_ok());
        assert!(check_scheme("about:blank").is_ok());
        for u in [
            "file:///C:/x",
            "ftp://x/",
            "javascript:alert(1)",
            "data:text/html,x",
            "chrome://settings",
        ] {
            assert!(check_scheme(u).is_err(), "应拒 {u}");
        }
    }

    #[test]
    fn extract_host_forms() {
        assert_eq!(
            extract_host("http://user:pw@Example.COM:8080/a").as_deref(),
            Some("example.com")
        );
        assert_eq!(extract_host("http://[::1]:8080/").as_deref(), Some("::1"));
        // WHATWG 把 IPv4-mapped IPv6 归一成十六进制形态（::ffff:7f00:1），仍须判为私网。
        let mapped = extract_host("https://[::ffff:127.0.0.1]/x").unwrap();
        assert!(
            is_private_or_reserved(mapped.parse().unwrap()),
            "mapped={mapped}"
        );
        assert_eq!(extract_host("about:blank"), None);
    }

    #[test]
    fn static_checks_block_private_and_allow_public() {
        for u in [
            "http://127.0.0.1/",
            "http://localhost:8080/",
            "http://169.254.169.254/latest/meta-data",
            "http://[::1]:9222/",
            "http://[::ffff:127.0.0.1]/",
            "http://[::ffff:169.254.169.254]/",
            "http://192.168.3.1/",
            "http://10.0.0.5/",
            "http://foo.localhost/",
            "http://metadata/",
            "http://metadata.google.internal/computeMetadata/v1/",
            "file:///etc/passwd",
            // P1 回归：WHATWG 归一后的十进制/十六进制/八进制/短写 IPv4 与反斜杠歧义 URL
            "http://2130706433/",
            "http://0x7f.0.0.1/",
            "http://0177.0.0.1/",
            "http://127.1/",
            "http://2852039166/",
            r"http://127.0.0.1:80\@evil.com/",
        ] {
            assert!(check_url_static(u).is_err(), "应拦 {u}");
        }
        for u in ["http://example.com/", "https://8.8.8.8/", "about:blank"] {
            assert!(check_url_static(u).is_ok(), "不该拦 {u}");
        }
    }

    #[tokio::test]
    async fn dns_failure_is_fail_closed() {
        // 不可解析的主机名不再放行（fail-closed）。
        let r = check_url("http://no-such-host-reticle.invalid/").await;
        assert!(
            matches!(r, Err(AbError::Policy(_))),
            "应 fail-closed: {r:?}"
        );
    }
}
