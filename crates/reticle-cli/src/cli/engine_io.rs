//! 引擎安装共用 I/O 工具（安全下载、Zip-Slip/Bomb 防护解压、无符号链接复制、临时守卫）。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use reticle_core::error::{AbError, Result};

pub(crate) fn curl_download(url: &str, dest: &Path) -> Result<()> {
    let curl = if cfg!(windows) { "curl.exe" } else { "curl" };
    let st = std::process::Command::new(curl)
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

pub(crate) fn safe_expand_zip(zip: &Path, dest: &Path) -> Result<()> {
    safe_expand_archive(zip, dest, false)
}

/// 安全解压 zip/tar.gz（零命令注入 + Zip-Slip 防护 + Zip-Bomb 上限 2 GiB / 5,000 条目）。
///
/// `allow_confined_rel_symlinks`: macOS Chromium `.app` bundle 内 `Versions/Current` 等相对符号链接
/// 需要保留；开启后仅允许**相对且解析目标严格留在 `dest` 内**的符号链接，越界或绝对链接仍一律拒绝。
pub(crate) fn safe_expand_archive(
    zip: &Path,
    dest: &Path,
    allow_confined_rel_symlinks: bool,
) -> Result<()> {
    std::fs::create_dir_all(dest).map_err(|e| AbError::Other(format!("创建解压目录失败: {e}")))?;
    #[cfg(windows)]
    {
        let _ = allow_confined_rel_symlinks;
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

    #[cfg(not(windows))]
    {
        const PY_SCRIPT: &str = r#"
import os, stat, tarfile, zipfile
arc_path = os.environ["RETICLE_ZIP"]
dest_root = os.path.realpath(os.environ["RETICLE_DEST"])
allow_rel_symlinks = os.environ.get("RETICLE_ALLOW_REL_SYMLINKS") == "1"
prefix = dest_root if dest_root.endswith(os.sep) else dest_root + os.sep
max_entries, max_bytes = 5000, 2 * 1024 * 1024 * 1024
total_bytes = 0

def check_rel(rel, allow_root=False):
    if ":" in rel or rel.startswith("/") or rel.startswith("\\"):
        raise RuntimeError(f"archive-slip rejected (absolute path): {rel}")
    joined = os.path.normpath(os.path.join(dest_root, rel))
    if not (joined == dest_root or joined.startswith(prefix)):
        raise RuntimeError(f"archive-slip rejected (escapes dest): {rel}")
    if not allow_root and joined == dest_root:
        raise RuntimeError(f"archive-slip rejected (dest root overwrite): {rel}")
    # 解析父目录真实路径（穿透途中已创建的合法符号链接），确保最终落点绝不逃逸 dest_root
    parent_real = os.path.realpath(os.path.dirname(joined))
    if not (parent_real == dest_root or parent_real.startswith(prefix)):
        raise RuntimeError(f"archive-slip rejected (parent escapes dest): {rel}")
    if joined == dest_root:
        return dest_root
    safe_target = os.path.join(parent_real, os.path.basename(joined))
    if not safe_target.startswith(prefix):
        raise RuntimeError(f"archive-slip rejected (resolved target escapes dest): {rel}")
    return safe_target

def safe_create_symlink(target, link_dest, rel):
    if not allow_rel_symlinks:
        raise RuntimeError(f"symlink entry rejected: {rel}")
    if not link_dest or os.path.isabs(link_dest) or link_dest.startswith("\\"):
        raise RuntimeError(f"absolute symlink rejected: {rel} -> {link_dest}")
    real_dir = os.path.realpath(os.path.dirname(target))
    if not (real_dir == dest_root or real_dir.startswith(prefix)):
        raise RuntimeError(f"symlink parent escapes dest: {rel}")
    lex_resolved = os.path.normpath(os.path.join(real_dir, link_dest))
    real_resolved = os.path.realpath(lex_resolved)
    for cand in (lex_resolved, real_resolved):
        if not (cand == dest_root or cand.startswith(prefix)):
            raise RuntimeError(f"escaping symlink rejected: {rel} -> {link_dest}")
    os.makedirs(real_dir, exist_ok=True)
    link_path = os.path.join(real_dir, os.path.basename(target))
    if os.path.lexists(link_path):
        os.unlink(link_path)
    os.symlink(link_dest, link_path)

def open_safe_file(target, rel):
    if target == dest_root:
        raise RuntimeError(f"refusing to overwrite dest_root: {rel}")
    if os.path.islink(target):
        raise RuntimeError(f"refusing to follow existing symlink on write: {rel}")
    os.makedirs(os.path.dirname(target), exist_ok=True)
    return open(target, "wb")

if zipfile.is_zipfile(arc_path):
    with zipfile.ZipFile(arc_path, "r") as zf:
        infos = zf.infolist()
        if len(infos) > max_entries:
            raise RuntimeError(f"zip entries exceed limit ({max_entries})")
        for info in infos:
            rel = info.filename
            if not rel:
                continue
            mode = info.external_attr >> 16
            if info.is_dir():
                target = check_rel(rel, allow_root=True)
                os.makedirs(target, exist_ok=True)
                continue
            target = check_rel(rel, allow_root=False)
            if stat.S_ISLNK(mode):
                link_dest = zf.read(info).decode("utf-8", "strict")
                safe_create_symlink(target, link_dest, rel)
                continue
            with zf.open(info, "r") as src, open_safe_file(target, rel) as dst:
                while True:
                    chunk = src.read(65536)
                    if not chunk:
                        break
                    total_bytes += len(chunk)
                    if total_bytes > max_bytes:
                        raise RuntimeError("zip-bomb rejected (exceeds 2 GiB)")
                    dst.write(chunk)
            if mode & 0o111:
                os.chmod(target, (mode & 0o777) | 0o700)
else:
    with tarfile.open(arc_path, "r:*") as tf:
        count = 0
        for m in tf:
            count += 1
            if count > max_entries:
                raise RuntimeError(f"archive entries exceed limit ({max_entries})")
            rel = m.name
            if not rel or rel == ".":
                continue
            if m.isdir():
                target = check_rel(rel, allow_root=True)
                os.makedirs(target, exist_ok=True)
                continue
            target = check_rel(rel, allow_root=False)
            if m.issym():
                safe_create_symlink(target, m.linkname, rel)
                continue
            if m.islnk() or not m.isfile():
                raise RuntimeError(f"unsafe tar entry rejected: {rel}")
            src = tf.extractfile(m)
            if src is None:
                continue
            with src, open_safe_file(target, rel) as dst:
                while True:
                    chunk = src.read(65536)
                    if not chunk:
                        break
                    total_bytes += len(chunk)
                    if total_bytes > max_bytes:
                        raise RuntimeError("archive-bomb rejected (exceeds 2 GiB)")
                    dst.write(chunk)
            if m.mode & 0o111:
                os.chmod(target, (m.mode & 0o777) | 0o700)
"#;
        let out = std::process::Command::new("python3")
            .args(["-c", PY_SCRIPT])
            .env("RETICLE_ZIP", zip)
            .env("RETICLE_DEST", dest)
            .env(
                "RETICLE_ALLOW_REL_SYMLINKS",
                if allow_confined_rel_symlinks {
                    "1"
                } else {
                    "0"
                },
            )
            .output()
            .map_err(|e| AbError::Other(format!("调用 python3 安全解压失败: {e}")))?;
        if !out.status.success() {
            return Err(AbError::Other(format!(
                "解压失败: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(())
    }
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
    copy_dir_inner(src, dst, src, false)
}

/// 保留目录树内相对符号链接（专用于 macOS Chromium `.app` bundle），越界/绝对符号链接仍一律拒绝。
pub(crate) fn copy_dir_with_confined_symlinks(src: &Path, dst: &Path) -> Result<()> {
    copy_dir_inner(src, dst, src, true)
}

fn copy_dir_inner(src: &Path, dst: &Path, src_root: &Path, allow_rel_symlinks: bool) -> Result<()> {
    std::fs::create_dir_all(dst).map_err(|e| AbError::Other(format!("创建目录失败: {e}")))?;
    for e in std::fs::read_dir(src)
        .map_err(|e| AbError::Other(format!("读目录失败: {e}")))?
        .flatten()
    {
        let p = e.path();
        let meta = std::fs::symlink_metadata(&p)
            .map_err(|e| AbError::Other(format!("读取 {} 元数据失败: {e}", p.display())))?;
        let t = dst.join(e.file_name());
        if meta.file_type().is_symlink() {
            if !allow_rel_symlinks {
                return Err(AbError::Other(format!(
                    "拒绝复制符号链接（安全边界）: {}",
                    p.display()
                )));
            }
            let link_target = std::fs::read_link(&p)
                .map_err(|e| AbError::Other(format!("读取符号链接 {} 失败: {e}", p.display())))?;
            if link_target.is_absolute() {
                return Err(AbError::Other(format!(
                    "拒绝复制绝对符号链接: {} -> {}",
                    p.display(),
                    link_target.display()
                )));
            }
            let norm_root = normalize_lex(src_root);
            let norm_dest = normalize_lex(&p.parent().unwrap_or(src_root).join(&link_target));
            if !norm_dest.starts_with(&norm_root) {
                return Err(AbError::Other(format!(
                    "拒绝复制越界符号链接: {} -> {}",
                    p.display(),
                    link_target.display()
                )));
            }
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&link_target, &t).map_err(|e| {
                    AbError::Other(format!("创建符号链接 {} 失败: {e}", t.display()))
                })?;
                continue;
            }
            #[cfg(not(unix))]
            {
                return Err(AbError::Other(format!(
                    "当前平台不支持复制符号链接: {}",
                    p.display()
                )));
            }
        }
        if meta.is_dir() {
            copy_dir_inner(&p, &t, src_root, allow_rel_symlinks)?;
        } else {
            std::fs::copy(&p, &t)
                .map_err(|e| AbError::Other(format!("复制 {} 失败: {e}", p.display())))?;
        }
    }
    Ok(())
}

/// 纯词法路径归一化（不穿透符号链接），校验相对符号链接是否留在根目录内。
fn normalize_lex(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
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
