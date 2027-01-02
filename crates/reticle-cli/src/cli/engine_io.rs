//! 引擎安装共用 I/O 工具（安全下载、Zip-Slip/Bomb 防护解压、无符号链接复制、临时守卫）。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use reticle_core::error::{AbError, Result};

pub(crate) fn curl_download(url: &str, dest: &Path) -> Result<()> {
    let st = std::process::Command::new("curl.exe")
        .args([
            "-L",
            "--fail",
            "--silent",
            "--show-error",
            "--proto",
            "=https,http",
            "--connect-timeout",
            "20",
            "--max-time",
            "600",
            "--retry",
            "2",
            "-o",
        ])
        .arg(dest)
        .arg(url)
        .output()
        .map_err(|e| AbError::Other(format!("调用 curl 失败: {e}")))?;
    if !st.status.success() {
        let err = String::from_utf8_lossy(&st.stderr);
        return Err(AbError::Other(format!(
            "下载失败 {url}: {}",
            err.trim().chars().take(200).collect::<String>()
        )));
    }
    Ok(())
}

/// 安全解压 zip（零命令注入 + Zip-Slip 防护 + Zip-Bomb 上限 2 GiB / 5,000 条目）。
///
/// 路径仅通过 `RETICLE_ZIP`/`RETICLE_DEST` 环境变量传入 PowerShell 常量脚本，
/// 杜绝单引号/元字符注入；逐条检查归一化路径严格落在目标目录内并拒绝盘符/冒号/绝对路径。
pub(crate) fn safe_expand_zip(zip: &Path, dest: &Path) -> Result<()> {
    std::fs::create_dir_all(dest).map_err(|e| AbError::Other(format!("创建解压目录失败: {e}")))?;
    const PS_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zipPath = $env:RETICLE_ZIP
$destRoot = [System.IO.Path]::GetFullPath($env:RETICLE_DEST)
if (-not $destRoot.EndsWith([System.IO.Path]::DirectorySeparatorChar)) {
  $destRoot = $destRoot + [System.IO.Path]::DirectorySeparatorChar
}
$maxEntries = 5000
$maxBytes = [int64]2147483648
$totalBytes = [int64]0
$count = 0
$archive = [System.IO.Compression.ZipFile]::OpenRead($zipPath)
try {
  foreach ($entry in $archive.Entries) {
    $count++
    if ($count -gt $maxEntries) { throw "zip entries exceed limit ($maxEntries)" }
    $rel = $entry.FullName
    if ([string]::IsNullOrEmpty($rel)) { continue }
    if ($rel.Contains(':') -or $rel.StartsWith('/') -or $rel.StartsWith('\')) {
      throw "zip-slip rejected (absolute or drive path): $rel"
    }
    $clean = $rel -replace '/', [System.IO.Path]::DirectorySeparatorChar
    $target = [System.IO.Path]::GetFullPath([System.IO.Path]::Combine($destRoot, $clean))
    if (-not $target.StartsWith($destRoot, [System.StringComparison]::OrdinalIgnoreCase)) {
      throw "zip-slip rejected (escapes dest): $rel"
    }
    if ($rel.EndsWith('/') -or $rel.EndsWith('\')) {
      [System.IO.Directory]::CreateDirectory($target) | Out-Null
      continue
    }
    $parent = [System.IO.Path]::GetDirectoryName($target)
    if ($parent) { [System.IO.Directory]::CreateDirectory($parent) | Out-Null }
    $inStream = $entry.Open()
    try {
      $outStream = [System.IO.File]::Create($target)
      try {
        $buf = New-Object byte[] 65536
        while (($n = $inStream.Read($buf, 0, $buf.Length)) -gt 0) {
          $totalBytes += $n
          if ($totalBytes -gt $maxBytes) { throw "zip-bomb rejected (exceeds 2 GiB)" }
          $outStream.Write($buf, 0, $n)
        }
      } finally { $outStream.Dispose() }
    } finally { $inStream.Dispose() }
  }
} finally { $archive.Dispose() }
"#;
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", PS_SCRIPT])
        .env("RETICLE_ZIP", zip)
        .env("RETICLE_DEST", dest)
        .output()
        .map_err(|e| AbError::Other(format!("调用安全解压失败: {e}")))?;
    if !out.status.success() {
        return Err(AbError::Other(format!(
            "解压失败: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(())
}

/// 等待进程退出（上限 `max_wait`），避免 Windows 删除引擎目录时撞到句柄占用。
pub(crate) fn wait_pid_exit(pid: u32, max_wait: Duration) {
    let deadline = Instant::now() + max_wait;
    while Instant::now() < deadline {
        if !reticle_core::proc::pid_alive(pid) {
            return;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
}

pub(crate) fn copy_dir_all(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst).map_err(|e| AbError::Other(format!("创建目录失败: {e}")))?;
    for e in std::fs::read_dir(src)
        .map_err(|e| AbError::Other(format!("读目录失败: {e}")))?
        .flatten()
    {
        let p = e.path();
        let meta = std::fs::symlink_metadata(&p)
            .map_err(|e| AbError::Other(format!("读取 {} 元数据失败: {e}", p.display())))?;
        if meta.file_type().is_symlink() {
            return Err(AbError::Other(format!(
                "拒绝复制符号链接（安全边界）: {}",
                p.display()
            )));
        }
        let t = dst.join(e.file_name());
        if meta.is_dir() {
            copy_dir_all(&p, &t)?;
        } else {
            std::fs::copy(&p, &t)
                .map_err(|e| AbError::Other(format!("复制 {} 失败: {e}", p.display())))?;
        }
    }
    Ok(())
}

/// 临时目录守卫：任何提前返回都自动清掉；成功原子切换后可 `disarm()`。
pub(crate) struct TmpGuard(Option<PathBuf>);

impl TmpGuard {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    pub(crate) fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for TmpGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_dir_all(p);
        }
    }
}

#[cfg(test)]
mod zip_security_tests {
    use super::safe_expand_zip;
    use std::io::Write;

    fn make_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = Vec::new();
        let mut central = Vec::new();
        for &(name, data) in entries {
            let offset = buf.len() as u32;
            let nb = name.as_bytes();
            let crc = crc32(data);
            buf.write_all(b"PK\x03\x04").unwrap();
            buf.write_all(&20u16.to_le_bytes()).unwrap();
            buf.write_all(&0u16.to_le_bytes()).unwrap();
            buf.write_all(&0u16.to_le_bytes()).unwrap();
            buf.write_all(&0u16.to_le_bytes()).unwrap();
            buf.write_all(&0u16.to_le_bytes()).unwrap();
            buf.write_all(&crc.to_le_bytes()).unwrap();
            buf.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
            buf.write_all(&(data.len() as u32).to_le_bytes()).unwrap();
            buf.write_all(&(nb.len() as u16).to_le_bytes()).unwrap();
            buf.write_all(&0u16.to_le_bytes()).unwrap();
            buf.write_all(nb).unwrap();
            buf.write_all(data).unwrap();

            central.write_all(b"PK\x01\x02").unwrap();
            central.write_all(&20u16.to_le_bytes()).unwrap();
            central.write_all(&20u16.to_le_bytes()).unwrap();
            central.write_all(&0u16.to_le_bytes()).unwrap();
            central.write_all(&0u16.to_le_bytes()).unwrap();
            central.write_all(&0u16.to_le_bytes()).unwrap();
            central.write_all(&0u16.to_le_bytes()).unwrap();
            central.write_all(&crc.to_le_bytes()).unwrap();
            central
                .write_all(&(data.len() as u32).to_le_bytes())
                .unwrap();
            central
                .write_all(&(data.len() as u32).to_le_bytes())
                .unwrap();
            central.write_all(&(nb.len() as u16).to_le_bytes()).unwrap();
            central.write_all(&0u16.to_le_bytes()).unwrap();
            central.write_all(&0u16.to_le_bytes()).unwrap();
            central.write_all(&0u16.to_le_bytes()).unwrap();
            central.write_all(&0u16.to_le_bytes()).unwrap();
            central.write_all(&0u32.to_le_bytes()).unwrap();
            central.write_all(&offset.to_le_bytes()).unwrap();
            central.write_all(nb).unwrap();
        }
        let cd_offset = buf.len() as u32;
        let cd_size = central.len() as u32;
        buf.extend_from_slice(&central);
        buf.write_all(b"PK\x05\x06").unwrap();
        buf.write_all(&0u16.to_le_bytes()).unwrap();
        buf.write_all(&0u16.to_le_bytes()).unwrap();
        buf.write_all(&(entries.len() as u16).to_le_bytes())
            .unwrap();
        buf.write_all(&(entries.len() as u16).to_le_bytes())
            .unwrap();
        buf.write_all(&cd_size.to_le_bytes()).unwrap();
        buf.write_all(&cd_offset.to_le_bytes()).unwrap();
        buf.write_all(&0u16.to_le_bytes()).unwrap();
        buf
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for &b in data {
            c ^= b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    (c >> 1) ^ 0xedb8_8320
                } else {
                    c >> 1
                };
            }
        }
        !c
    }

    #[test]
    fn rejects_zip_slip_and_handles_single_quote_paths() {
        let base = std::env::temp_dir().join(format!("reticle-O'Brien-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        let good_zip = base.join("good.zip");
        let good_out = base.join("out");
        std::fs::write(&good_zip, make_stored_zip(&[("sub/ok.txt", b"hello")])).unwrap();
        safe_expand_zip(&good_zip, &good_out).expect("含单引号路径应安全解压");
        assert_eq!(
            std::fs::read_to_string(good_out.join("sub").join("ok.txt")).unwrap(),
            "hello"
        );

        let evil_zip = base.join("evil.zip");
        let evil_out = base.join("evil_out");
        std::fs::write(&evil_zip, make_stored_zip(&[("../pwned.txt", b"bad")])).unwrap();
        assert!(
            safe_expand_zip(&evil_zip, &evil_out).is_err(),
            "Zip-Slip 路径穿越必须拒绝"
        );
        assert!(!base.join("pwned.txt").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
