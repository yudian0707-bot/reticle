//! 导航安全闸门：域名 allowlist。
//!
//! 语义（刻意的保守默认）：
//! * allowlist 为空 = 不限制（兼容 CLI 的历史行为）；
//! * `*` = 允许一切；
//! * 条目 `example.com` 匹配 `example.com` 与本域的所有子域（`a.example.com`）；
//! * `file` / `about` / `data` 作为条目时，分别放行对应 scheme；
//! * 其余一律拒绝，错误类型是 [`AbError::Policy`]（退出码 5）。
//!
//! 子域匹配逐标签比较，不会把 `notexample.com` 当成 `example.com`。

use serde::{Deserialize, Serialize};

use crate::error::{AbError, Result};

/// 一个 Space/进程的安全策略。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Policy {
    /// 允许的域名/scheme 条目（已小写化）
    pub allow: Vec<String>,
    /// `--observe`：动作后把「这次动作期间页面发生了什么」（网络失败 / console / 页面异常）
    /// 折进返回体。
    #[serde(default)]
    pub observe: bool,
    /// 内核是否带 WebMCP 特性（`--chrome-arg=--enable-features=WebMCP`）：
    /// 打开后 snapshot 会附一行页面注册的工具名。
    #[serde(default)]
    pub webmcp: bool,
    /// `--record <file>`：把这次命令录进 flow 文件（只有 CLI 会设；serve/MCP 不设）。
    #[serde(default)]
    pub record: Option<std::path::PathBuf>,
    /// `--block-trackers`（0.10.0 Wave 2）：open 时用 `Network.setBlockedURLs` 拦广告/追踪域。
    #[serde(default)]
    pub block_trackers: bool,
    /// `--block-private-network`（0.10.0 Wave 2）：SSRF 防护（内网/云元数据/本地协议）。
    #[serde(default)]
    pub block_private_network: bool,
}

impl Policy {
    /// 从命令行/配置文件收集的条目构造；空字符串与 `#` 注释会被丢掉。
    pub fn new<I, S>(entries: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut allow = Vec::new();
        for raw in entries {
            let entry = raw.as_ref().trim().to_ascii_lowercase();
            if entry.is_empty() || entry.starts_with('#') {
                continue;
            }
            // `*.example.com` 与 `example.com` 同义：都覆盖子域。
            let entry = entry.strip_prefix("*.").unwrap_or(&entry).to_string();
            if !allow.contains(&entry) {
                allow.push(entry);
            }
        }
        Self {
            allow,
            observe: false,
            webmcp: false,
            record: None,
            block_trackers: false,
            block_private_network: false,
        }
    }

    /// 打开/关闭动作期观测（`--observe`）。
    pub fn with_observe(mut self, on: bool) -> Self {
        self.observe = on;
        self
    }

    /// 标记内核是否开了 WebMCP。
    pub fn with_webmcp(mut self, on: bool) -> Self {
        self.webmcp = on;
        self
    }

    /// 是否配置了 allowlist（空 = 不限制）。
    pub fn is_enabled(&self) -> bool {
        !self.allow.is_empty()
    }

    /// 人类可读的 allowlist 摘要。
    pub fn describe(&self) -> String {
        if self.allow.is_empty() {
            "未配置（不限制）".to_string()
        } else {
            self.allow.join(", ")
        }
    }

    /// 检查一个已归一化的 URL 是否允许导航。
    pub fn check_url(&self, url: &str) -> Result<()> {
        if !self.is_enabled() || self.allow.iter().any(|a| a == "*") {
            return Ok(());
        }
        let Some(host) = host_of(url) else {
            return Err(AbError::Policy(format!(
                "无法识别的 URL: {url}（允许: {}）",
                self.describe()
            )));
        };
        if self.matches(&host) {
            Ok(())
        } else {
            Err(AbError::Policy(format!(
                "域名不在 allowlist: {host}（允许: {}）；用 --allow-domain {host} 显式添加",
                self.describe()
            )))
        }
    }

    /// 判断主机名是否命中 allowlist。
    pub fn matches(&self, host: &str) -> bool {
        let host = host.trim_matches('.').to_ascii_lowercase();
        self.allow.iter().any(|entry| {
            if entry == "*" || entry == &host {
                return true;
            }
            // 子域：必须以 `.entry` 结尾，避免 notexample.com 误命中。
            host.len() > entry.len() + 1
                && host.ends_with(entry.as_str())
                && host.as_bytes()[host.len() - entry.len() - 1] == b'.'
        })
    }
}

/// 取 URL 的「主机」：http(s) 取 host；file/about/data 取 scheme。
fn host_of(url: &str) -> Option<String> {
    // `about:` / `data:` 没有 `//`，单独处理。
    for scheme in ["about", "data"] {
        if url
            .get(..scheme.len() + 1)
            .is_some_and(|p| p.eq_ignore_ascii_case(&format!("{scheme}:")))
        {
            return Some(scheme.to_string());
        }
    }
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let scheme = scheme.to_ascii_lowercase();
    if scheme == "file" || scheme == "about" || scheme == "data" {
        return Some(scheme);
    }
    if scheme != "http" && scheme != "https" && scheme != "ws" && scheme != "wss" {
        return None;
    }
    // 反斜杠在 WHATWG URL 里等价于 `/`：`https://evil.com\@allowed.com` 的真实主机是 evil.com。
    let authority = rest.split(['/', '?', '#', '\u{5c}']).next().unwrap_or("");
    // 去掉 userinfo
    let authority = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    if authority.is_empty() {
        return None;
    }
    // IPv6: [::1]:8080
    if let Some(end) = authority.rfind(']') {
        let host = authority[..=end].trim_matches(['[', ']']).to_string();
        return Some(host);
    }
    let host = authority
        .rsplit_once(':')
        .filter(|(_, port)| port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty())
        .map(|(h, _)| h)
        .unwrap_or(authority);
    if host.is_empty() {
        None
    } else {
        Some(host.to_ascii_lowercase())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_list_allows_everything() {
        let p = Policy::new(Vec::<String>::new());
        assert!(p.check_url("https://anything.example/").is_ok());
    }

    #[test]
    fn host_and_subdomains_match_but_lookalikes_do_not() {
        let p = Policy::new(["example.com"]);
        assert!(p.check_url("https://example.com/x").is_ok());
        assert!(p.check_url("https://a.b.example.com/").is_ok());
        assert!(p.check_url("https://notexample.com/").is_err());
        assert!(p.check_url("https://example.com.evil/").is_err());
    }

    #[test]
    fn wildcard_and_scheme_entries() {
        let p = Policy::new(["*"]);
        assert!(p.check_url("https://x.test/").is_ok());
        let p = Policy::new(["file", "about"]);
        assert!(p.check_url("file:///C:/x.html").is_ok());
        assert!(p.check_url("about:blank").is_ok());
        assert!(p.check_url("https://example.com").is_err());
    }

    #[test]
    fn ports_and_ipv6() {
        assert_eq!(
            host_of("http://127.0.0.1:8899/x").as_deref(),
            Some("127.0.0.1")
        );
        assert_eq!(host_of("http://[::1]:8899/").as_deref(), Some("::1"));
        let p = Policy::new(["127.0.0.1"]);
        assert!(p.check_url("http://127.0.0.1:8899/set").is_ok());
    }
}

#[cfg(test)]
mod backslash_tests {
    use super::*;

    #[test]
    fn backslash_authority_uses_the_real_host() {
        let p = Policy::new(["allowed.com"]);
        assert!(p.check_url("https://allowed.com/x").is_ok());
        assert!(p.check_url(r"https://evil.com\@allowed.com/x").is_err());
        assert!(p.check_url(r"https://allowed.com\@evil.com/x").is_ok());
        assert_eq!(
            host_of(r"https://evil.com\@allowed.com/x").as_deref(),
            Some("evil.com")
        );
    }
}
