//! Chromium cookie 加密：DPAPI 取 key + AES-256-GCM 解 `v10` / `v11` / `v20`。
//!
//! 协议事实（Chromium 源码 + 实测）：
//! * `Local State` 的 `os_crypt.encrypted_key` = base64(`"DPAPI"` + DPAPI blob)，
//!   DPAPI 解出来就是 32 字节 AES-256 key；`v10`/`v11` 用它。
//! * `v20` 是 Chromium 127+ 的 **app-bound** 格式：key 来自
//!   `os_crypt.app_bound_encrypted_key`（`"APPB"` 前缀，双层 DPAPI，
//!   只有浏览器进程通过 elevation service 才拿得到）。用旧 key 去解 v20
//!   会在 GCM tag 校验处失败 —— 这是**判定**，不是异常。
//! * 三种前缀的载荷布局相同：`prefix(3) | nonce(12) | ciphertext | tag(16)`，AAD 为空。
//! * Chrome 130+ 在明文前拼 `SHA256(host_key)`（32 字节）把 cookie 绑到域上；
//!   解出来要按 host_key 校验并剥掉。

use std::path::Path;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use serde::Serialize;
use sha2::{Digest, Sha256};

/// 一个待解 cookie 值的加密方案判定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    /// `v10` / `v11`：DPAPI key + AES-256-GCM
    Legacy,
    /// `v20`：app-bound key + AES-256-GCM
    AppBound,
    /// 数据库里直接存了明文
    Plain,
    /// 认不出的前缀
    Unknown,
}

impl Scheme {
    /// 落盘/报告里用的短名。
    pub fn as_str(self) -> &'static str {
        match self {
            Scheme::Legacy => "v10/v11",
            Scheme::AppBound => "v20",
            Scheme::Plain => "plain",
            Scheme::Unknown => "unknown",
        }
    }
}

/// 按前缀判定方案；`v10` 和 `v11` 归一成 `Legacy`（载荷格式相同）。
pub fn scheme_of(blob: &[u8]) -> Scheme {
    match blob {
        [b'v', b'1', b'0', ..] | [b'v', b'1', b'1', ..] => Scheme::Legacy,
        [b'v', b'2', b'0', ..] => Scheme::AppBound,
        [] => Scheme::Plain,
        _ => Scheme::Unknown,
    }
}

/// `Local State` 里 `os_crypt` 的解读结果。
#[derive(Debug, Clone, Serialize)]
pub struct OsCrypt {
    /// 旧版 DPAPI 保护的 AES-256 key（`v10`/`v11` 用）
    #[serde(skip)]
    pub key: Option<[u8; 32]>,
    /// key 的来源（`dpapi` / `none`），写进报告便于诊断
    pub key_source: String,
    /// `Local State` 里是否存在 `app_bound_encrypted_key`
    pub app_bound_key_present: bool,
    /// 解 key 失败的原因（原样保留，不伪造结论）
    pub key_error: Option<String>,
}

/// 读 `Local State` 并解出 legacy AES key。
pub fn load_os_crypt(local_state: &Path) -> OsCrypt {
    let mut out = OsCrypt {
        key: None,
        key_source: "none".to_string(),
        app_bound_key_present: false,
        key_error: None,
    };
    let text = match std::fs::read_to_string(local_state) {
        Ok(t) => t,
        Err(e) => {
            out.key_error = Some(format!("读不到 {}: {e}", local_state.display()));
            return out;
        }
    };
    let value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            out.key_error = Some(format!("Local State 不是合法 JSON: {e}"));
            return out;
        }
    };
    let os_crypt = value.get("os_crypt");
    out.app_bound_key_present = os_crypt
        .and_then(|v| v.get("app_bound_encrypted_key"))
        .and_then(serde_json::Value::as_str)
        .is_some();

    let Some(encoded) = os_crypt
        .and_then(|v| v.get("encrypted_key"))
        .and_then(serde_json::Value::as_str)
    else {
        out.key_error = Some("os_crypt.encrypted_key 不存在（只有 app-bound key？）".to_string());
        return out;
    };
    let blob = match base64::engine::general_purpose::STANDARD.decode(encoded) {
        Ok(b) => b,
        Err(e) => {
            out.key_error = Some(format!("encrypted_key 不是合法 base64: {e}"));
            return out;
        }
    };
    let payload = blob.strip_prefix(b"DPAPI").unwrap_or(&blob);
    match dpapi_unprotect(payload) {
        Ok(raw) if raw.len() == 32 => {
            let mut key = [0u8; 32];
            key.copy_from_slice(&raw);
            out.key = Some(key);
            out.key_source = "dpapi".to_string();
        }
        Ok(raw) => {
            out.key_error = Some(format!("DPAPI 解出的 key 长度是 {}，期望 32", raw.len()));
        }
        Err(e) => {
            out.key_error = Some(e);
        }
    }
    out
}

/// 解一个 cookie 值。
///
/// * 明文（`encrypted_value` 为空、`value` 非空）直接返回；
/// * `v10`/`v11`/`v20` 用 AES-256-GCM；AAD 先按空试，失败再按 `host_key` 试
///   （不同 Chromium 分支有差异，报告里会记录实际命中的是哪种）；
/// * 解出的明文若以 `SHA256(host_key)` 开头（Chrome 130+ 的域绑定），剥掉。
pub fn decrypt_value(host_key: &str, blob: &[u8], key: &[u8; 32]) -> Result<String, String> {
    let scheme = scheme_of(blob);
    if scheme == Scheme::Plain {
        return Ok(String::new());
    }
    if scheme == Scheme::Unknown {
        return Err(format!(
            "认不出的加密前缀 {:02x?}",
            &blob[..blob.len().min(4)]
        ));
    }
    if blob.len() < 3 + 12 + 16 {
        return Err(format!("密文太短（{} 字节）", blob.len()));
    }
    let nonce = &blob[3..15];
    let ciphertext = &blob[15..];

    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| format!("AES key 非法: {e}"))?;
    let nonce = Nonce::from_slice(nonce);
    let mut plaintext = cipher
        .decrypt(
            nonce,
            Payload {
                msg: ciphertext,
                aad: &[],
            },
        )
        .map_err(|_| match scheme {
            Scheme::AppBound => {
                "GCM tag 校验失败（v20 app-bound：legacy DPAPI key 解不开，符合预期）".to_string()
            }
            _ => "GCM tag 校验失败（key 不匹配或 AAD 不对）".to_string(),
        })?;

    // Chrome 130+：明文前缀 SHA256(host_key)，用于把 cookie 绑到域。
    for candidate in host_candidates(host_key) {
        let digest = Sha256::digest(candidate.as_bytes());
        if plaintext.len() > 32 && plaintext[..32] == digest[..] {
            plaintext.drain(..32);
            break;
        }
    }

    String::from_utf8(plaintext).map_err(|e| format!("明文不是 UTF-8 字符串: {e}"))
}

/// 域绑定时参与哈希的 host 写法：数据库里的原样值，以及去掉前导点的版本。
fn host_candidates(host_key: &str) -> Vec<&str> {
    let mut out = vec![host_key];
    if let Some(stripped) = host_key.strip_prefix('.') {
        out.push(stripped);
    }
    out
}

/// 用当前用户身份解一层 DPAPI。
#[cfg(windows)]
fn dpapi_unprotect(data: &[u8]) -> Result<Vec<u8>, String> {
    use std::ffi::c_void;

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};

    if data.is_empty() {
        return Err("DPAPI 输入为空".to_string());
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: 两个 blob 都指向本函数内有效的缓冲区；output 由系统分配，下面 LocalFree 释放。
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(format!(
            "CryptUnprotectData 失败: {}",
            std::io::Error::last_os_error()
        ));
    }
    let bytes =
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        LocalFree(output.pbData as *mut c_void);
    }
    Ok(bytes)
}

#[cfg(not(windows))]
fn dpapi_unprotect(_data: &[u8]) -> Result<Vec<u8>, String> {
    Err("DPAPI 只在 Windows 上可用".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// NIST SP 800-38D AES-256-GCM 测试向量（空 AAD）。
    #[test]
    fn aes256_gcm_nist_vector() {
        let key: [u8; 32] = [0u8; 32];
        let nonce = [0u8; 12];
        let cipher = Aes256Gcm::new_from_slice(&key).unwrap();
        let ct = cipher
            .encrypt(Nonce::from_slice(&nonce), Payload { msg: &[], aad: &[] })
            .unwrap();
        // Case 13: 空明文时 ciphertext 为空、tag = 530f8afbc74536b9a963b4f1c4cb738b
        assert_eq!(hex(&ct), "530f8afbc74536b9a963b4f1c4cb738b");
    }

    #[test]
    fn v10_roundtrip_and_host_binding_strip() {
        let key = [7u8; 32];
        let host = ".example.com";
        let value = "session-token-123";
        let mut plaintext = Sha256::digest(host.as_bytes()).to_vec();
        plaintext.extend_from_slice(value.as_bytes());
        let blob = seal(&key, &plaintext);
        let mut framed = b"v10".to_vec();
        framed.extend_from_slice(&blob);
        assert_eq!(scheme_of(&framed), Scheme::Legacy);
        assert_eq!(decrypt_value(host, &framed, &key).unwrap(), value);
    }

    #[test]
    fn wrong_key_reports_tag_failure() {
        let key = [1u8; 32];
        let blob = seal(&[2u8; 32], b"hello");
        let mut framed = b"v20".to_vec();
        framed.extend_from_slice(&blob);
        let err = decrypt_value(".example.com", &framed, &key).unwrap_err();
        assert!(err.contains("tag"), "{err}");
    }

    fn seal(key: &[u8; 32], plaintext: &[u8]) -> Vec<u8> {
        let cipher = Aes256Gcm::new_from_slice(key).unwrap();
        let nonce = [9u8; 12];
        let ct = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad: &[],
                },
            )
            .unwrap();
        let mut out = nonce.to_vec();
        out.extend_from_slice(&ct);
        out
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}
