//! 内核探测：找 Chrome（优先）/ Edge（回退），并读出版本号。

use std::path::{Path, PathBuf};

use crate::error::{AbError, Result};

/// 受控内核类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KernelKind {
    /// Google Chrome
    Chrome,
    /// Microsoft Edge
    Edge,
    /// Obscura（纯 Rust 无头 CDP 引擎，0.10.0 可选第二引擎）
    Obscura,
}

impl KernelKind {
    /// 落盘/日志用的短名。
    pub fn as_str(self) -> &'static str {
        match self {
            KernelKind::Chrome => "chrome",
            KernelKind::Edge => "edge",
            KernelKind::Obscura => "obscura",
        }
    }

    /// 从落盘字符串还原。
    pub fn from_name(s: &str) -> Self {
        match s {
            "edge" => KernelKind::Edge,
            "obscura" => KernelKind::Obscura,
            _ => KernelKind::Chrome,
        }
    }
}

/// 一个可用的内核。
#[derive(Debug, Clone)]
pub struct KernelSpec {
    /// 可执行文件绝对路径
    pub path: PathBuf,
    /// 内核类型
    pub kind: KernelKind,
    /// 版本号（可能为 `unknown`）
    pub version: String,
}

/// 探测候选列表。顺序即优先级：Chrome 全部在前，Edge 在后。
///
/// 与 `docs/spec-s0-s1.md` 一致：`%ProgramFiles%\Google\Chrome\...` 优先，
/// 缺失时回退 `%ProgramFiles(x86)%\Microsoft\Edge\...`。
/// `reticle engine install chromium` 的托管引擎目录（`<root>/engines/chromium/`）。
pub fn chromium_engine_dir() -> PathBuf {
    crate::paths::root_dir().join("engines").join("chromium")
}

pub fn candidates() -> Vec<(KernelKind, PathBuf)> {
    let mut out: Vec<(KernelKind, PathBuf)> = Vec::new();

    // 0.11.0：托管引擎优先（reticle engine install chromium 装到 <root>/engines/chromium）。
    let managed = chromium_engine_dir();
    #[cfg(windows)]
    {
        out.push((KernelKind::Chrome, managed.join("chrome.exe")));
        out.push((
            KernelKind::Chrome,
            managed.join("chrome-win64").join("chrome.exe"),
        ));

        let bases = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"];
        for var in bases {
            if let Some(base) = std::env::var_os(var) {
                let base = PathBuf::from(base);
                out.push((
                    KernelKind::Chrome,
                    base.join("Google")
                        .join("Chrome")
                        .join("Application")
                        .join("chrome.exe"),
                ));
            }
        }
        let edge_bases = ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"];
        for var in edge_bases {
            if let Some(base) = std::env::var_os(var) {
                let base = PathBuf::from(base);
                out.push((
                    KernelKind::Edge,
                    base.join("Microsoft")
                        .join("Edge")
                        .join("Application")
                        .join("msedge.exe"),
                ));
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        out.push((
            KernelKind::Chrome,
            managed.join("Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"),
        ));
        out.push((KernelKind::Chrome, managed.join("chrome")));
        out.push((
            KernelKind::Chrome,
            PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
        ));
        out.push((
            KernelKind::Chrome,
            PathBuf::from("/Applications/Chromium.app/Contents/MacOS/Chromium"),
        ));
        out.push((
            KernelKind::Edge,
            PathBuf::from("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"),
        ));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        out.push((KernelKind::Chrome, managed.join("chrome")));
        out.push((
            KernelKind::Chrome,
            managed.join("chrome-linux64").join("chrome"),
        ));
        for bin in [
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
            "/snap/bin/chromium",
        ] {
            out.push((KernelKind::Chrome, PathBuf::from(bin)));
        }
        for bin in ["/usr/bin/microsoft-edge", "/usr/bin/microsoft-edge-stable"] {
            out.push((KernelKind::Edge, PathBuf::from(bin)));
        }
        if let Some(paths) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&paths) {
                for (kind, name) in [
                    (KernelKind::Chrome, "google-chrome"),
                    (KernelKind::Chrome, "chromium"),
                    (KernelKind::Chrome, "chromium-browser"),
                    (KernelKind::Edge, "microsoft-edge"),
                ] {
                    out.push((kind, dir.join(name)));
                }
            }
        }
    }
    out
}

/// 环境变量里手工指定内核路径（便于测试与锁定版本）。
pub fn env_override() -> Option<PathBuf> {
    for key in ["RETICLE_KERNEL", "RETICLE_CHROME"] {
        if let Some(v) = std::env::var_os(key) {
            let p = PathBuf::from(v);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// 按优先级探测内核。
///
/// `explicit` 非空时只认它（用户显式指定，找不到就报错，不静默回退）。
pub fn detect_kernel(explicit: Option<&Path>) -> Result<KernelSpec> {
    if let Some(path) = explicit {
        if !path.is_file() {
            return Err(AbError::kernel(format!(
                "指定的内核不存在: {}",
                path.display()
            )));
        }
        let kind = kind_of(path);
        let version = read_version(path);
        return Ok(KernelSpec {
            path: path.to_path_buf(),
            kind,
            version,
        });
    }

    if let Some(path) = env_override() {
        let kind = kind_of(&path);
        let version = read_version(&path);
        tracing::info!(path = %path.display(), version = %version, "内核来自环境变量覆盖");
        return Ok(KernelSpec {
            path,
            kind,
            version,
        });
    }

    for (kind, path) in candidates() {
        if path.is_file() {
            let version = read_version(&path);
            tracing::info!(kind = kind.as_str(), path = %path.display(), version = %version, "探测到内核");
            return Ok(KernelSpec {
                path,
                kind,
                version,
            });
        }
    }

    Err(AbError::kernel(
        "未找到 Chrome / Edge。请安装其一，或用 --chrome <path> / RETICLE_KERNEL 指定",
    ))
}

fn kind_of(path: &Path) -> KernelKind {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if name.contains("obscura") {
        KernelKind::Obscura
    } else if name.contains("msedge") || name.contains("edge") {
        KernelKind::Edge
    } else {
        KernelKind::Chrome
    }
}

/// 读内核版本号。
///
/// **不再执行 `msedge.exe --version`。** 上一轮已经给这个探测加过硬超时，
/// 但实测发现它的问题不只是「可能挂住」，而是会**真的拉起一整个内核**：
/// 在 .22 上（会话交互态、没有默认 profile 的 Edge 在跑）执行
/// `msedge.exe --version` 打印 0 字节、退出码 0，同时留下 10 个 msedge 进程
/// （browser + gpu + utility + renderer，命令行里带 `--version --flag-switches-begin`）；
/// 若已经有默认 profile 的 Edge 在跑，它则打印「正在现有浏览器会话中打开。」——
/// 上一版把这个中文提示的最后一个词当成了版本号，于是落盘/日志里出现
/// `version=????????????????д???` 这种垃圾值。
///
/// 副作用不止是脏数据：每次 CLI 冷启动都会额外拉一个默认 profile 的浏览器
/// （抢 CPU、抢焦点、留下我们不管的进程），而它与我们自己的内核同时启动，
/// 正是「open 导航失败 / is_alive 探测超时」这类偶发失败的温床。
///
/// 因此改成纯文件系统推断：Chromium 系的安装布局是
/// `Application\145.0.3800.70\msedge.exe`（Chrome 同理），
/// 取 exe 所在目录名或该目录下最高版本子目录即可，零进程、零风险。
/// 真值仍然可以由 `Browser.getVersion` 在 attach 后补齐。
pub fn read_version(path: &Path) -> String {
    if let Some(parent) = path.parent() {
        if let Some(name) = parent.file_name().and_then(|s| s.to_str()) {
            if looks_like_version(name) {
                return name.to_string();
            }
        }
        if let Some(best) = highest_version_dir(parent) {
            return best;
        }
        // 0.11.0：托管引擎目录带 version.txt（"chromium 140.0.7339.80"）；
        // macOS `.app` 在 `engines/chromium/Google Chrome for Testing.app/Contents/MacOS/...`（距根目录 4 层），
        // 沿祖先向上最多查 5 层即可全平台命中。
        for dir in path.ancestors().skip(1).take(5) {
            if let Ok(txt) = std::fs::read_to_string(dir.join("version.txt")) {
                if let Some(v) = txt
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().last())
                    .filter(|v| looks_like_version(v))
                {
                    return v.to_string();
                }
            }
        }
    }
    tracing::debug!(path = %path.display(), "目录布局里推断不出内核版本，按 unknown 处理");
    "unknown".to_string()
}

/// 版本号形态：纯 ASCII 数字与点，且至少有一个点（`145.0.3800.70`）。
fn looks_like_version(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 32
        && text.contains('.')
        && text.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// 在 `dir` 下找版本号最大的子目录（Chromium 把每个版本装在自己的子目录里）。
fn highest_version_dir(dir: &Path) -> Option<String> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut best: Option<(Vec<u64>, String)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !looks_like_version(&name) || !entry.path().is_dir() {
            continue;
        }
        let key: Vec<u64> = name
            .split('.')
            .filter_map(|part| part.parse::<u64>().ok())
            .collect();
        let better = match &best {
            Some((current, _)) => key > *current,
            None => true,
        };
        if better {
            best = Some((key, name));
        }
    }
    best.map(|(_, name)| name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_shape_is_strict() {
        assert!(looks_like_version("145.0.3800.70"));
        assert!(looks_like_version("1.2"));
        // 「正在现有浏览器会话中打开。」这类本地化提示、以及空串/超长串都必须拒绝。
        assert!(!looks_like_version("unknown"));
        assert!(!looks_like_version("正在现有浏览器会话中打开。"));
        assert!(!looks_like_version("145.0 beta"));
        assert!(!looks_like_version(""));
        assert!(!looks_like_version(&"1".repeat(64)));
    }

    #[test]
    fn reads_version_from_directory_layout() {
        // 布局 A：exe 就在版本目录里（Application\145.0.3800.70\msedge.exe）
        let root = std::env::temp_dir().join(format!("ab-ver-test-{}", std::process::id()));
        let versioned = root.join("145.0.3800.70");
        std::fs::create_dir_all(&versioned).unwrap();
        let exe = versioned.join("msedge.exe");
        std::fs::write(&exe, b"stub").unwrap();
        assert_eq!(read_version(&exe), "145.0.3800.70");

        // 布局 B：exe 在 Application 根下，版本在子目录里 → 取最高版本
        let flat = root.join("Application");
        let newer = flat.join("146.0.1.2");
        std::fs::create_dir_all(&newer).unwrap();
        std::fs::create_dir_all(flat.join("145.0.3800.70")).unwrap();
        let flat_exe = flat.join("msedge.exe");
        std::fs::write(&flat_exe, b"stub").unwrap();
        assert_eq!(read_version(&flat_exe), "146.0.1.2");

        // 布局 C：什么线索都没有 → unknown（绝不退回去执行 --version）
        let bare = root.join("bare");
        std::fs::create_dir_all(&bare).unwrap();
        let bare_exe = bare.join("msedge.exe");
        std::fs::write(&bare_exe, b"stub").unwrap();
        assert_eq!(read_version(&bare_exe), "unknown");

        let _ = std::fs::remove_dir_all(&root);
    }
}
