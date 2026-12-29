//! URL 归一化：补协议、把本地文件路径转成 `file://` URL。

/// 把用户输入的统一成可导航的 URL。
///
/// - 已带协议（`http(s)://` / `file://` / `about:` / `data:` / `chrome://`）原样返回；
/// - 本机上真实存在的文件路径 → `file:///` + 百分号编码（Windows 反斜杠转正斜杠）；
/// - 其余按域名处理，补 `https://`。
pub fn normalise(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    for prefix in [
        "http://",
        "https://",
        "file://",
        "about:",
        "data:",
        "chrome://",
        "edge://",
    ] {
        if lower.starts_with(prefix) {
            return trimmed.to_string();
        }
    }

    let path = std::path::Path::new(trimmed);
    if path.is_file() {
        if let Ok(abs) = std::path::absolute(path) {
            let text = abs.to_string_lossy().replace('\\', "/");
            let body = if text.starts_with('/') {
                format!("file://{text}")
            } else {
                // Windows 盘符形式：D:/x/y -> file:///D:/x/y
                format!("file:///{text}")
            };
            return percent_encode(&body);
        }
    }

    format!("https://{trimmed}")
}

/// 是否已是带协议的绝对 URL（`https:` / `file:` / `about:` / `javascript:` …）。
pub fn is_absolute(raw: &str) -> bool {
    url::Url::parse(raw.trim()).is_ok()
}

/// 把相对 URL 按当前页地址解析成绝对 URL（绝对 URL 原样返回）。
/// 解析不了（空串、缺 base）返回 `None`，由调用方决定报错还是原样使用。
pub fn resolve(base: &str, raw: &str) -> Option<String> {
    let raw = raw.trim();
    if let Ok(u) = url::Url::parse(raw) {
        return Some(u.to_string());
    }
    let base = url::Url::parse(base.trim()).ok()?;
    base.join(raw).ok().map(|u| u.to_string())
}

/// 最小百分号编码：只放行 URL 结构里安全且我们需要的字符，其余按 UTF-8 字节编码。
fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        let ch = byte as char;
        let keep = ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~' | ':' | '/');
        if keep {
            out.push(ch);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_existing_scheme() {
        assert_eq!(normalise("https://example.com"), "https://example.com");
        assert_eq!(normalise("about:blank"), "about:blank");
    }

    #[test]
    fn adds_https_for_bare_host() {
        assert_eq!(normalise("example.com"), "https://example.com");
    }

    #[test]
    fn encodes_non_ascii_file_path() {
        let encoded = percent_encode("file:///D:/本地/tests/form.html");
        assert!(encoded.starts_with("file:///D:/%E6%9C%AC"));
        assert!(encoded.ends_with("form.html"));
    }
}

#[cfg(test)]
mod resolve_tests {
    use super::*;

    #[test]
    fn resolves_relative_urls_against_base() {
        assert_eq!(
            resolve("https://a.com/dir/page", "/api").as_deref(),
            Some("https://a.com/api")
        );
        assert_eq!(
            resolve("https://a.com/dir/page", "../b").as_deref(),
            Some("https://a.com/b")
        );
        assert_eq!(
            resolve("https://a.com/dir/page", "https://x.com/q").as_deref(),
            Some("https://x.com/q")
        );
        assert!(resolve("about:blank", "/api").is_none());
    }

    #[test]
    fn absolute_detection() {
        assert!(is_absolute("https://a.com"));
        assert!(is_absolute("javascript:alert(1)"));
        assert!(!is_absolute("/api"));
        assert!(!is_absolute("api/x"));
    }
}
