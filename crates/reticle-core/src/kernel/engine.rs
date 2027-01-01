//! 引擎（Chromium / Obscura）选择、能力声明与路由规则（0.10.0）。

use crate::error::{AbError, Result};

use super::detect::KernelKind;

/// 用户可选的引擎。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineChoice {
    /// 真 Chrome / Edge（默认，100% 兼容旧行为）
    Chromium,
    /// Obscura 纯 Rust 无头引擎（CDP 兼容）
    Obscura,
    /// 智能路由：需要 attach/profile/headful 或未安装时走 Chromium，否则优先 Obscura，失败回退
    Auto,
}

impl EngineChoice {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "chromium" | "chrome" | "edge" | "cdp" => Ok(EngineChoice::Chromium),
            "obscura" => Ok(EngineChoice::Obscura),
            "auto" => Ok(EngineChoice::Auto),
            other => Err(AbError::BadArg(format!(
                "--engine 只支持 chromium|obscura|auto，收到: {other}"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            EngineChoice::Chromium => "chromium",
            EngineChoice::Obscura => "obscura",
            EngineChoice::Auto => "auto",
        }
    }
}

/// 引擎能力声明（诚实暴露差异，供上层策略判断）。
#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct EngineCaps {
    /// Chromium 的 isolated world 与主世界隔离 V8；Obscura 的 createIsolatedWorld 共享 window
    pub true_isolated_world: bool,
    /// 支持 `SystemInfo.getProcessInfo` 取主进程 pid
    pub system_info_pid: bool,
    /// 同一 CDP 连接（WS）跨多条命令持久化（Obscura 每连接独占 isolate）
    pub persistent_across_ws: bool,
    /// 支持 connect/attach 用户已有浏览器
    pub attach_supported: bool,
    /// 支持 Page.startScreencast
    pub screencast_supported: bool,
    /// 支持 Overlay.highlight*
    pub overlay_supported: bool,
    /// 冷启动档位（给人看的说明）
    pub cold_start_tier: &'static str,
}

/// 给定内核类型返回能力表。
pub fn caps_for(kind: KernelKind) -> EngineCaps {
    match kind {
        KernelKind::Obscura => EngineCaps {
            true_isolated_world: false,
            system_info_pid: false,
            persistent_across_ws: true,
            attach_supported: false,
            screencast_supported: false,
            overlay_supported: true,
            cold_start_tier: "~20ms",
        },
        KernelKind::Chrome | KernelKind::Edge => EngineCaps {
            true_isolated_world: true,
            system_info_pid: true,
            persistent_across_ws: true,
            attach_supported: true,
            screencast_supported: true,
            overlay_supported: true,
            cold_start_tier: "~0.5-1s",
        },
    }
}

/// 落盘字符串 → 内核种类（未知按 Chrome）。
pub fn kind_of_name(name: &str) -> KernelKind {
    KernelKind::from_name(name)
}

/// 解析最终生效的引擎。
///
/// 规则：
/// * 未显式指定（`explicit=false`）：已落盘 `obscura` 的 Space 自动沿用 Obscura；其余一律 Chromium（旧行为）。
/// * 显式 `chromium`：落盘是 obscura → 冲突报错（提示先 space close）。
/// * 显式 `obscura`：落盘是 chrome/edge → 冲突报错；否则 Obscura。
/// * 显式 `auto`：落盘 obscura → Obscura；落盘 chrome/edge → Chromium；
///   新 Space → 装了 Obscura 就选它，否则 Chromium。
pub fn resolve_engine(
    stored_kind: Option<&str>,
    choice: EngineChoice,
    explicit: bool,
    obscura_available: bool,
) -> Result<EngineChoice> {
    let stored = stored_kind.map(str::trim).filter(|s| !s.is_empty());
    let stored_obscura = stored == Some("obscura");
    let stored_chromium = matches!(stored, Some("chrome") | Some("edge"));
    if !explicit {
        return Ok(if stored_obscura {
            EngineChoice::Obscura
        } else {
            EngineChoice::Chromium
        });
    }
    match choice {
        EngineChoice::Chromium => {
            if stored_obscura {
                return Err(AbError::BadArg(
                    "这个 Space 正在使用 Obscura 引擎；先 `reticle space close <name>` 再切回 Chromium".to_string(),
                ));
            }
            Ok(EngineChoice::Chromium)
        }
        EngineChoice::Obscura => {
            if stored_chromium {
                return Err(AbError::BadArg(
                    "这个 Space 正在使用 Chromium 内核；先 `reticle space close <name>` 再切到 Obscura".to_string(),
                ));
            }
            Ok(EngineChoice::Obscura)
        }
        EngineChoice::Auto => Ok(if stored_obscura {
            EngineChoice::Obscura
        } else if stored_chromium {
            EngineChoice::Chromium
        } else if obscura_available {
            EngineChoice::Obscura
        } else {
            EngineChoice::Chromium
        }),
    }
}

/// 目标引擎是否就是 Obscura。
pub fn wants_obscura(effective: EngineChoice) -> bool {
    effective == EngineChoice::Obscura
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_follows_stored_kind() {
        assert_eq!(
            resolve_engine(Some("obscura"), EngineChoice::Chromium, false, false).unwrap(),
            EngineChoice::Obscura
        );
        assert_eq!(
            resolve_engine(Some("chrome"), EngineChoice::Chromium, false, true).unwrap(),
            EngineChoice::Chromium
        );
        assert_eq!(
            resolve_engine(None, EngineChoice::Chromium, false, true).unwrap(),
            EngineChoice::Chromium
        );
    }

    #[test]
    fn explicit_conflicts_error() {
        assert!(resolve_engine(Some("obscura"), EngineChoice::Chromium, true, true).is_err());
        assert!(resolve_engine(Some("chrome"), EngineChoice::Obscura, true, true).is_err());
        assert!(resolve_engine(Some("edge"), EngineChoice::Obscura, true, true).is_err());
        assert!(resolve_engine(Some("obscura"), EngineChoice::Obscura, true, true).is_ok());
    }

    #[test]
    fn auto_routes_new_spaces_by_availability() {
        assert_eq!(
            resolve_engine(None, EngineChoice::Auto, true, true).unwrap(),
            EngineChoice::Obscura
        );
        assert_eq!(
            resolve_engine(None, EngineChoice::Auto, true, false).unwrap(),
            EngineChoice::Chromium
        );
        assert_eq!(
            resolve_engine(Some("chrome"), EngineChoice::Auto, true, true).unwrap(),
            EngineChoice::Chromium
        );
        assert_eq!(
            resolve_engine(Some("obscura"), EngineChoice::Auto, true, true).unwrap(),
            EngineChoice::Obscura
        );
    }
}
