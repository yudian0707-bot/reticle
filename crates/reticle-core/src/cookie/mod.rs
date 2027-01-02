//! Cookie：从 Chrome/Edge 读取+解密、跨 Space 导出/导入、CDP 注入。
//!
//! 安全边界：
//! * 只读用户的营盘：Cookie 库先复制再读，从不写回，也不改 `Local State`；
//! * 解密结论只报实测值（见 `CookieReadReport`），app-bound 解不开就如实计数；
//! * 导出的 JSON 里是**明文**凭据，只写调用方指定的路径。

pub mod crypto;
pub mod db;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::{AbError, Result};

pub use crypto::{scheme_of, Scheme};
pub use db::{discover, read_profile, CookieReadReport, ProfileInfo};

/// 支持的浏览器内核来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserKind {
    Chrome,
    Edge,
    Chromium,
}

impl BrowserKind {
    /// 解析 `--from` 的取值。
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.to_ascii_lowercase().as_str() {
            "chrome" | "google-chrome" => Ok(Self::Chrome),
            "edge" | "msedge" => Ok(Self::Edge),
            "chromium" => Ok(Self::Chromium),
            other => Err(AbError::BadArg(format!(
                "--from 只支持 chrome / edge / chromium / file，收到: {other}"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chrome => "chrome",
            Self::Edge => "edge",
            Self::Chromium => "chromium",
        }
    }

    /// 浏览器默认 `User Data` 根目录（Windows / macOS / Linux）。
    pub fn user_data_dir(self) -> Option<PathBuf> {
        #[cfg(windows)]
        {
            let base = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
            Some(match self {
                Self::Chrome => base.join("Google").join("Chrome").join("User Data"),
                Self::Edge => base.join("Microsoft").join("Edge").join("User Data"),
                Self::Chromium => base.join("Chromium").join("User Data"),
            })
        }
        #[cfg(target_os = "macos")]
        {
            let base = PathBuf::from(std::env::var_os("HOME")?)
                .join("Library")
                .join("Application Support");
            Some(match self {
                Self::Chrome => base.join("Google").join("Chrome"),
                Self::Edge => base.join("Microsoft Edge"),
                Self::Chromium => base.join("Chromium"),
            })
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let base = PathBuf::from(std::env::var_os("HOME")?).join(".config");
            Some(match self {
                Self::Chrome => base.join("google-chrome"),
                Self::Edge => base.join("microsoft-edge"),
                Self::Chromium => base.join("chromium"),
            })
        }
    }
}

/// 浏览器无关的 cookie 表示（导出文件与 CDP 注入共用）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cookie {
    /// 域；以 `.` 开头的表示包含子域
    pub domain: String,
    pub name: String,
    #[serde(default)]
    pub value: String,
    #[serde(default = "default_path")]
    pub path: String,
    /// Unix 秒；`None` = 会话 cookie
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<i64>,
    #[serde(default)]
    pub secure: bool,
    #[serde(default)]
    pub http_only: bool,
    /// `lax` / `strict` / `none`；`None` = 未指定
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_site: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_scheme: Option<String>,
}

fn default_path() -> String {
    "/".to_string()
}

impl Cookie {
    /// 过期判断（会话 cookie 永不过期）。
    pub fn is_expired(&self, now_secs: i64) -> bool {
        matches!(self.expires, Some(ts) if ts <= now_secs)
    }

    /// 是否命中域名后缀过滤（`--domain example.com` 也匹配 `.example.com`）。
    pub fn matches_domain(&self, suffix: &str) -> bool {
        let host = self.domain.trim_start_matches('.');
        let want = suffix.trim_start_matches('.');
        host == want || host.ends_with(&format!(".{want}"))
    }

    /// 转成 `Storage.setCookies` 的 CookieParam。
    pub fn to_cdp(&self) -> Value {
        let mut obj = json!({
            "name": self.name,
            "value": self.value,
            "domain": self.domain,
            "path": self.path,
            "secure": self.secure,
            "httpOnly": self.http_only,
        });
        if let Some(expires) = self.expires {
            obj["expires"] = json!(expires);
        }
        if let Some(same_site) = &self.same_site {
            let cdp = match same_site.to_ascii_lowercase().as_str() {
                "lax" => "Lax",
                "strict" => "Strict",
                "none" => "None",
                _ => "",
            };
            if !cdp.is_empty() {
                obj["sameSite"] = json!(cdp);
            }
        }
        if let Some(scheme) = &self.source_scheme {
            obj["sourceScheme"] = json!(scheme);
        }
        obj
    }

    /// 从 `Storage.getCookies` 的返回项转回来。
    pub fn from_cdp(value: &Value) -> Option<Self> {
        let domain = value.get("domain")?.as_str()?.to_string();
        let name = value.get("name")?.as_str()?.to_string();
        let value_str = value
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let expires = value.get("expires").and_then(Value::as_f64).and_then(|f| {
            if f > 0.0 {
                Some(f as i64)
            } else {
                None
            }
        });
        Some(Self {
            domain,
            name,
            value: value_str,
            path: value
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("/")
                .to_string(),
            expires,
            secure: value
                .get("secure")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            http_only: value
                .get("httpOnly")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            same_site: value
                .get("sameSite")
                .and_then(Value::as_str)
                .map(|s| s.to_ascii_lowercase()),
            source_scheme: value
                .get("sourceScheme")
                .and_then(Value::as_str)
                .map(str::to_string),
        })
    }
}

/// 导出文件格式（`cookies export` 写、`cookies import --from file:` 读）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CookieFile {
    pub version: u32,
    pub exported_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space: Option<String>,
    pub cookies: Vec<Cookie>,
}

impl CookieFile {
    pub fn new(space: Option<String>, cookies: Vec<Cookie>) -> Self {
        Self {
            version: 1,
            exported_at: crate::paths::now_ms() as i64 / 1000,
            space,
            cookies,
        }
    }
}

/// 从文件读导出格式，兼容直接给一个 cookie 数组。
pub fn read_cookie_file(path: &std::path::Path) -> Result<Vec<Cookie>> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| AbError::BadArg(format!("读不到 cookie 文件 {}: {e}", path.display())))?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|e| AbError::BadArg(format!("cookie 文件不是合法 JSON: {e}")))?;
    if value.is_array() {
        return serde_json::from_value(value)
            .map_err(|e| AbError::BadArg(format!("cookie 数组格式不对: {e}")));
    }
    let file: CookieFile = serde_json::from_value(value)
        .map_err(|e| AbError::BadArg(format!("cookie 文件格式不对: {e}")))?;
    if file.version != 1 {
        return Err(AbError::BadArg(format!(
            "cookie 文件版本 {} 不支持（只认 1）",
            file.version
        )));
    }
    Ok(file.cookies)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_suffix_match() {
        let c = Cookie {
            domain: ".example.com".into(),
            name: "a".into(),
            value: "b".into(),
            path: "/".into(),
            expires: None,
            secure: false,
            http_only: false,
            same_site: None,
            source_scheme: None,
        };
        assert!(c.matches_domain("example.com"));
        assert!(c.matches_domain(".example.com"));
        assert!(!c.matches_domain("notexample.com"));
    }

    #[test]
    fn cdp_roundtrip_keeps_fields() {
        let c = Cookie {
            domain: ".example.com".into(),
            name: "sid".into(),
            value: "v".into(),
            path: "/x".into(),
            expires: Some(1_900_000_000),
            secure: true,
            http_only: true,
            same_site: Some("lax".into()),
            source_scheme: Some("Secure".into()),
        };
        let back = Cookie::from_cdp(&c.to_cdp()).unwrap();
        assert_eq!(back.domain, c.domain);
        assert_eq!(back.expires, c.expires);
        assert_eq!(back.same_site.as_deref(), Some("lax"));
        assert!(back.secure && back.http_only);
    }
}
