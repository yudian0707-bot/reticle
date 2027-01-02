//! `reticle diff <A> <B>`：结构快照 diff + 纯 Rust PNG 视觉像素 diff + `--fail-on-diff` CI 门禁（0.11.0 Wave 3）。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use reticle_core::agent::cmd::Op;
use reticle_core::diff::{diff_png_files, diff_snapshot_text};
use serde_json::json;

use super::*;

fn looks_like_url(s: &str) -> bool {
    let lower = s.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://")
        || lower.starts_with("data:")
}

fn next_ephemeral_space(tag: &str) -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("diff-{tag}-{}-{n}", std::process::id())
}

async fn cleanup_ephemeral_space(space: &str) {
    crate::remote::space_close(space).await;
    if let Some(st) = SpaceState::load(space) {
        if !st.is_attached() && st.pid != 0 {
            reticle_core::kernel::kill_pid(st.pid);
            super::engine::wait_pid_exit(st.pid, std::time::Duration::from_secs(3));
        }
        let _ = std::fs::remove_file(SpaceState::path_for(space));
    }
    // 即使 Session::open 落盘 SpaceState 之前就失败，也要清理已建好的临时 profile 目录（Windows 释放文件锁给短暂重试）。
    let profile = paths::profile_dir_for(space);
    if profile.exists() {
        for _ in 0..6 {
            if std::fs::remove_dir_all(&profile).is_ok() || !profile.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        }
    }
}

async fn capture_url_snapshot(ctx: &Ctx, url: &str, tag: &str) -> Result<String> {
    let norm = reticle_core::url::normalise(url);
    ctx.policy.check_url(&norm)?;
    if ctx.policy.block_private_network {
        reticle_core::net::ssrf::check_url(&norm).await?;
    }
    let space = next_ephemeral_space(tag);
    let mut policy = ctx.policy.clone();
    policy.record = None;
    let res = async {
        let mut session = Session::open(&space, &ctx.launch).await?;
        agent::cmd::exec(
            &mut session,
            &space,
            &policy,
            ctx.approve,
            Op::Open {
                url: norm,
                block_trackers: policy.block_trackers,
            },
        )
        .await?;
        let reply = agent::cmd::exec(
            &mut session,
            &space,
            &policy,
            ctx.approve,
            Op::Snapshot {
                format: "text".to_string(),
                scope: "page".to_string(),
                diff: false,
                raw_clickable: false,
                root: None,
                no_closed_shadow: false,
                interactive: false,
                depth: None,
            },
        )
        .await?;
        Ok::<String, AbError>(reply.raw.unwrap_or(reply.human))
    }
    .await;
    cleanup_ephemeral_space(&space).await;
    res
}

async fn capture_url_png(ctx: &Ctx, url: &str, tag: &str, dest: &Path) -> Result<()> {
    let norm = reticle_core::url::normalise(url);
    ctx.policy.check_url(&norm)?;
    if ctx.policy.block_private_network {
        reticle_core::net::ssrf::check_url(&norm).await?;
    }
    let space = next_ephemeral_space(tag);
    let mut policy = ctx.policy.clone();
    policy.record = None;
    let res = async {
        let mut session = Session::open(&space, &ctx.launch).await?;
        agent::cmd::exec(
            &mut session,
            &space,
            &policy,
            ctx.approve,
            Op::Open {
                url: norm,
                block_trackers: policy.block_trackers,
            },
        )
        .await?;
        agent::cmd::exec(
            &mut session,
            &space,
            &policy,
            ctx.approve,
            Op::Screenshot {
                out: Some(dest.display().to_string()),
                annotate: false,
                target: None,
            },
        )
        .await?;
        Ok::<(), AbError>(())
    }
    .await;
    cleanup_ephemeral_space(&space).await;
    res
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn diff_cmd(
    ctx: &Ctx,
    left: &str,
    right: &str,
    mode: &str,
    threshold: Option<f64>,
    fail_on_diff: bool,
    out: Option<&Path>,
    tolerance: u8,
) -> Result<u8> {
    let mode_norm = mode.trim().to_ascii_lowercase();
    if mode_norm != "snapshot" && mode_norm != "visual" {
        return Err(AbError::BadArg(format!(
            "diff --mode 只支持 snapshot 或 visual，收到: {mode}"
        )));
    }
    let limit = threshold.unwrap_or(if mode_norm == "visual" { 0.1 } else { 0.0 });
    if !(0.0..=100.0).contains(&limit) {
        return Err(AbError::BadArg(format!(
            "--threshold 必须在 0..=100 之间，收到: {limit}"
        )));
    }

    if mode_norm == "snapshot" {
        if out.is_some() {
            return Err(AbError::BadArg(
                "diff --out 仅支持 --mode visual（输出 PNG 差异高亮图）".to_string(),
            ));
        }
        let text_a = if looks_like_url(left) {
            capture_url_snapshot(ctx, left, "a").await?
        } else {
            std::fs::read_to_string(left)
                .map_err(|e| AbError::BadArg(format!("读左侧快照文件 `{left}` 失败: {e}")))?
        };
        let text_b = if looks_like_url(right) {
            capture_url_snapshot(ctx, right, "b").await?
        } else {
            std::fs::read_to_string(right)
                .map_err(|e| AbError::BadArg(format!("读右侧快照文件 `{right}` 失败: {e}")))?
        };
        let report = diff_snapshot_text(&text_a, &text_b);
        let exceeded = report.diff_pct > limit;
        let exit_code = if fail_on_diff && exceeded { 1 } else { 0 };
        if ctx.json {
            let mut body = report.to_json();
            if let Some(obj) = body.as_object_mut() {
                obj.insert("ok".to_string(), json!(exit_code == 0));
                obj.insert("mode".to_string(), json!("snapshot"));
                obj.insert("left".to_string(), json!(left));
                obj.insert("right".to_string(), json!(right));
                obj.insert("threshold".to_string(), json!(limit));
                obj.insert("exceeded".to_string(), json!(exceeded));
            }
            ctx.emit_json(&body);
        } else {
            let st = Style::detect();
            println!(
                "{}  snapshot · diff={:.2}% (threshold {:.2}%) · +{} -{} ={}",
                if exceeded {
                    st.danger("DIFF")
                } else {
                    st.ok("SAME")
                },
                report.diff_pct,
                limit,
                report.added.len(),
                report.removed.len(),
                report.unchanged
            );
            for l in report.removed.iter().take(20) {
                println!("  - {l}");
            }
            for l in report.added.iter().take(20) {
                println!("  + {l}");
            }
        }
        return Ok(exit_code);
    }

    // visual mode：使用 RAII TmpGuard，无论 capture 报错、SSRF 拦截还是 panic 都绝不泄漏临时目录。
    let tmp_dir = std::env::temp_dir().join(format!(
        "reticle-diff-vis-{}-{}",
        std::process::id(),
        paths::now_ms()
    ));
    let mut _tmp_guard: Option<super::engine::TmpGuard> = None;
    let path_a: PathBuf = if looks_like_url(left) {
        std::fs::create_dir_all(&tmp_dir)?;
        _tmp_guard = Some(super::engine::TmpGuard::new(tmp_dir.clone()));
        let p = tmp_dir.join("left.png");
        capture_url_png(ctx, left, "va", &p).await?;
        p
    } else {
        PathBuf::from(left)
    };
    let path_b: PathBuf = if looks_like_url(right) {
        if _tmp_guard.is_none() {
            std::fs::create_dir_all(&tmp_dir)?;
            _tmp_guard = Some(super::engine::TmpGuard::new(tmp_dir.clone()));
        }
        let p = tmp_dir.join("right.png");
        capture_url_png(ctx, right, "vb", &p).await?;
        p
    } else {
        PathBuf::from(right)
    };

    let report = diff_png_files(&path_a, &path_b, tolerance, out)?;
    drop(_tmp_guard);
    let exceeded = report.diff_pct > limit;
    let exit_code = if fail_on_diff && exceeded { 1 } else { 0 };
    if ctx.json {
        let mut body = report.to_json();
        if let Some(obj) = body.as_object_mut() {
            obj.insert("ok".to_string(), json!(exit_code == 0));
            obj.insert("mode".to_string(), json!("visual"));
            obj.insert("left".to_string(), json!(left));
            obj.insert("right".to_string(), json!(right));
            obj.insert("threshold".to_string(), json!(limit));
            obj.insert("exceeded".to_string(), json!(exceeded));
        }
        ctx.emit_json(&body);
    } else {
        let st = Style::detect();
        println!(
            "{}  visual · diff={:.2}% ({}/{} px, threshold {:.2}%) · {}x{} vs {}x{}{}",
            if exceeded {
                st.danger("DIFF")
            } else {
                st.ok("SAME")
            },
            report.diff_pct,
            report.diff_pixels,
            report.total_pixels,
            limit,
            report.width_a,
            report.height_a,
            report.width_b,
            report.height_b,
            report
                .diff_png
                .as_deref()
                .map(|p| format!(" · out={p}"))
                .unwrap_or_default()
        );
    }
    Ok(exit_code)
}
