//! 从 Chrome / Edge 的 profile 里读 cookie（只读，绝不写用户的真实 profile）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

use super::crypto::{self, OsCrypt, Scheme};
use super::{BrowserKind, Cookie};
use crate::error::{AbError, Result};
use crate::paths;

/// Windows epoch（1601-01-01）到 Unix epoch 的秒数差。
const WINDOWS_EPOCH_OFFSET_SECS: i64 = 11_644_473_600;

/// 定位到某个浏览器 profile 的只读信息。
#[derive(Debug, Clone)]
pub struct ProfileInfo {
    pub browser: BrowserKind,
    pub profile_name: String,
    pub user_data_dir: PathBuf,
    pub profile_dir: PathBuf,
    pub local_state: PathBuf,
    pub cookies_db: Option<PathBuf>,
}

impl ProfileInfo {
    /// 该 profile 的 Cookie 库路径（现代版本在 `Network\Cookies`，旧版在 profile 根下）。
    fn detect_cookies_db(profile_dir: &Path) -> Option<PathBuf> {
        let modern = profile_dir.join("Network").join("Cookies");
        if modern.is_file() {
            return Some(modern);
        }
        let legacy = profile_dir.join("Cookies");
        if legacy.is_file() {
            return Some(legacy);
        }
        None
    }
}

/// 扫描本机可用的浏览器 profile。
///
/// `browser = None` 时按 Chrome → Edge → Chromium 顺序都扫；`profile = None` 时只看 `Default`。
pub fn discover(browser: Option<BrowserKind>, profile: Option<&str>) -> Result<Vec<ProfileInfo>> {
    let kinds: Vec<BrowserKind> = match browser {
        Some(k) => vec![k],
        None => vec![
            BrowserKind::Chrome,
            BrowserKind::Edge,
            BrowserKind::Chromium,
        ],
    };
    let profile_name = profile.unwrap_or("Default");
    let mut out = Vec::new();
    for kind in kinds {
        let Some(user_data_dir) = kind.user_data_dir() else {
            continue;
        };
        if !user_data_dir.is_dir() {
            continue;
        }
        let profile_dir = user_data_dir.join(profile_name);
        if !profile_dir.is_dir() {
            continue;
        }
        out.push(ProfileInfo {
            browser: kind,
            profile_name: profile_name.to_string(),
            local_state: user_data_dir.join("Local State"),
            cookies_db: ProfileInfo::detect_cookies_db(&profile_dir),
            profile_dir,
            user_data_dir,
        });
    }
    if out.is_empty() {
        return Err(AbError::BadArg(format!(
            "没有找到 {} 的 profile `{profile_name}`（Chrome/Edge 的 User Data 目录都不存在）",
            browser.map(BrowserKind::as_str).unwrap_or("Chrome/Edge")
        )));
    }
    Ok(out)
}

/// 读一个 profile 的所有 cookie 及解密统计。
///
/// 返回值里 `cookies` 只含**解成功的**、未过期的条目（导入/导出用），
/// 统计信息单独放在 `report` 里 —— 解不开的条目不会伪装成空值。
pub fn read_profile(profile: &ProfileInfo) -> Result<(CookieReadReport, Vec<Cookie>)> {
    let db_path = profile.cookies_db.clone().ok_or_else(|| {
        AbError::BadArg(format!(
            "{} 没有 Cookie 数据库",
            profile.profile_dir.display()
        ))
    })?;
    let db_bytes = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
    let os_crypt = crypto::load_os_crypt(&profile.local_state);

    let report = CookieReadReport {
        browser: profile.browser.as_str().to_string(),
        profile: profile.profile_name.clone(),
        profile_dir: profile.profile_dir.display().to_string(),
        cookies_db: db_path.display().to_string(),
        db_bytes,
        total: 0,
        scheme_counts: BTreeMap::new(),
        decrypted: 0,
        failed: 0,
        expired: 0,
        app_bound_key_present: os_crypt.app_bound_key_present,
        key_source: os_crypt.key_source.clone(),
        key_error: os_crypt.key_error.clone(),
        vault_rows: None,
        failures: Vec::new(),
    };

    // 复制一份再读：Edge/Chrome 常驻时会锁库，直接开只读也可能拿到 `database is locked`。
    let temp = temp_copy(&db_path)?;
    // 副本读完/出错后都要删；删除放在这里，保证 Connection 已经离开作用域。
    let outcome = read_copy(&temp, &report, &os_crypt);
    let _ = std::fs::remove_file(&temp);
    outcome
}

/// 在副本上执行实际查询。返回前 `Connection` 必须已关闭（Windows 才会放行删除文件）。
fn read_copy(
    temp: &Path,
    base: &CookieReadReport,
    os_crypt: &OsCrypt,
) -> Result<(CookieReadReport, Vec<Cookie>)> {
    let mut report = base.clone();
    let conn = Connection::open_with_flags(
        temp,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| AbError::other(format!("打不开 Cookie 库副本: {e}")))?;
    report.vault_rows = vault_rows(&conn).ok();

    // 先把行读成纯 Rust 结构，避免 `MappedRows` 借着 `stmt`/`conn` 把生命周期拖到最后。
    let mut db_rows: Vec<DbRow> = Vec::new();
    let mut row_errors = 0usize;
    {
        let mut stmt = conn
            .prepare(
                "SELECT host_key, name, value, encrypted_value, path, expires_utc, is_secure, \
                 is_httponly, samesite FROM cookies",
            )
            .map_err(|e| AbError::other(format!("Cookie 库结构不认识: {e}")))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(DbRow {
                    host_key: row.get::<_, String>(0)?,
                    name: row.get::<_, String>(1)?,
                    value: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    encrypted: row.get::<_, Option<Vec<u8>>>(3)?.unwrap_or_default(),
                    path: row
                        .get::<_, Option<String>>(4)?
                        .unwrap_or_else(|| "/".to_string()),
                    expires_utc: row.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    secure: row.get::<_, Option<i64>>(6)?.unwrap_or(0) != 0,
                    http_only: row.get::<_, Option<i64>>(7)?.unwrap_or(0) != 0,
                    same_site: row.get::<_, Option<i64>>(8)?.unwrap_or(-1),
                })
            })
            .map_err(|e| AbError::other(format!("查询 Cookie 表失败: {e}")))?;
        for row in rows {
            match row {
                Ok(row) => db_rows.push(row),
                Err(_) => row_errors += 1,
            }
        }
    }
    drop(conn);
    report.failed += row_errors;

    let now = now_secs();
    let mut cookies = Vec::new();
    for row in db_rows {
        report.total += 1;

        let expires = if row.expires_utc > 0 {
            Some(row.expires_utc / 1_000_000 - WINDOWS_EPOCH_OFFSET_SECS)
        } else {
            None
        };
        let expired = matches!(expires, Some(ts) if ts <= now);

        let value = if row.encrypted.is_empty() {
            *report
                .scheme_counts
                .entry(Scheme::Plain.as_str().to_string())
                .or_default() += 1;
            if row.value.is_empty() {
                // 空值 + 空密文：Chrome 用来「删除」某条 cookie 的墓碑，没有导入价值。
                continue;
            }
            report.decrypted += 1;
            row.value.clone()
        } else {
            let scheme = crypto::scheme_of(&row.encrypted);
            *report
                .scheme_counts
                .entry(scheme.as_str().to_string())
                .or_default() += 1;
            if expired {
                report.expired += 1;
                continue;
            }
            let Some(key) = os_crypt.key else {
                report.failed += 1;
                push_failure(
                    &mut report.failures,
                    format!(
                        "{} {}: 没有可用的 AES key（{}）",
                        row.host_key,
                        row.name,
                        os_crypt
                            .key_error
                            .clone()
                            .unwrap_or_else(|| "Local State 里没有 encrypted_key".to_string())
                    ),
                );
                continue;
            };
            match crypto::decrypt_value(&row.host_key, &row.encrypted, &key) {
                Ok(v) => {
                    report.decrypted += 1;
                    v
                }
                Err(e) => {
                    report.failed += 1;
                    if scheme == Scheme::AppBound {
                        if !report.failures.iter().any(|f| f.contains("app-bound")) {
                            push_failure(
                                &mut report.failures,
                                format!(
                                    "{} {}: {e}（Edge/Chrome 127+ app-bound，离线解不开）",
                                    row.host_key, row.name
                                ),
                            );
                        }
                    } else {
                        push_failure(
                            &mut report.failures,
                            format!("{} {}: {e}", row.host_key, row.name),
                        );
                    }
                    continue;
                }
            }
        };

        if expired {
            report.expired += 1;
            continue;
        }
        cookies.push(Cookie {
            domain: row.host_key,
            name: row.name,
            value,
            path: row.path,
            expires,
            secure: row.secure,
            http_only: row.http_only,
            same_site: same_site_name(row.same_site).map(str::to_string),
            source_scheme: None,
        });
    }

    Ok((report, cookies))
}

/// 读取/解密统计。所有计数都是实测值，不估算。
#[derive(Debug, Clone, Serialize)]
pub struct CookieReadReport {
    pub browser: String,
    pub profile: String,
    pub profile_dir: String,
    pub cookies_db: String,
    pub db_bytes: u64,
    /// `cookies` 表行数
    pub total: usize,
    /// 按加密前缀统计（`v10/v11` / `v20` / `plain` / `unknown`）
    pub scheme_counts: BTreeMap<String, usize>,
    /// 解出明文的条数（含明文存储的）
    pub decrypted: usize,
    /// 解不开的条数
    pub failed: usize,
    /// 已过期的条数（不算失败）
    pub expired: usize,
    /// `Local State` 是否有 `app_bound_encrypted_key`
    pub app_bound_key_present: bool,
    /// legacy key 的来源
    pub key_source: String,
    /// 解 key 失败的原因
    pub key_error: Option<String>,
    /// `encrypted_cookies` 表行数（存在时）
    pub vault_rows: Option<usize>,
    /// 最多 5 条失败样本
    pub failures: Vec<String>,
}

struct DbRow {
    host_key: String,
    name: String,
    value: String,
    encrypted: Vec<u8>,
    path: String,
    expires_utc: i64,
    secure: bool,
    http_only: bool,
    same_site: i64,
}

fn same_site_name(raw: i64) -> Option<&'static str> {
    match raw {
        0 => Some("none"),
        1 => Some("lax"),
        2 => Some("strict"),
        _ => None,
    }
}

fn push_failure(list: &mut Vec<String>, msg: String) {
    if list.len() < 5 {
        list.push(msg);
    }
}

fn vault_rows(conn: &Connection) -> Result<usize> {
    conn.query_row("SELECT COUNT(*) FROM encrypted_cookies", [], |row| {
        row.get::<_, i64>(0)
    })
    .map(|n| n as usize)
    .map_err(|e| AbError::other(e.to_string()))
}

/// 复制到 `%LOCALAPPDATA%\agent-browser\tmp` 再读，读完删除。
fn temp_copy(db_path: &Path) -> Result<PathBuf> {
    let dir = paths::root_dir().join("tmp");
    paths::ensure_dir(&dir)?;
    let name = format!(
        "cookies-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let dest = dir.join(name);
    std::fs::copy(db_path, &dest).map_err(|e| {
        AbError::other(format!(
            "复制 Cookie 库失败（{}）：{e}。浏览器可能正锁着该文件，先关掉浏览器再试。",
            db_path.display()
        ))
    })?;
    Ok(dest)
}

/// Unix 秒。`SystemTime` 失败时按 0 处理（只会让过期判断更宽松）。
fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
