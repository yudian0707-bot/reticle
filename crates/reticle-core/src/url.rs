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
