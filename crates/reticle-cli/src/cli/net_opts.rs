//! 网络侧全局参数（0.10.0 Wave 2）：`--block-trackers` / `--block-private-network`。

use clap::Args;

/// 全局网络防护参数（也可用 `RETICLE_BLOCK_TRACKERS=1` / `RETICLE_BLOCK_PRIVATE_NETWORK=1`）。
#[derive(Debug, Clone, Default, Args)]
pub struct NetOpts {
    /// 拦截广告 / 分析 / 遥测 / 指纹域（open 时 Network.setBlockedURLs，零 DOM 注入）
    #[arg(long = "block-trackers", global = true, help_heading = "高级/内核参数")]
    pub block_trackers: bool,

    /// SSRF 防护：拒绝内网 / 保留地址 / 云元数据 / 本地协议，逐跳复核重定向
    #[arg(
        long = "block-private-network",
        global = true,
        help_heading = "高级/内核参数"
    )]
    pub block_private_network: bool,
}

/// 布尔环境变量：`1/true/yes/on` 为真（大小写不敏感）。
pub(crate) fn env_flag(key: &str) -> bool {
    std::env::var(key)
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}
