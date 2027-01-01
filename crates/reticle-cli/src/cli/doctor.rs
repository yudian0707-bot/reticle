//! `reticle doctor`（0.6.0 三档结论 + CDP 探活）。

use super::*;

pub(crate) async fn doctor(ctx: &Ctx) -> Result<u8> {
    let mut checks: Vec<(String, &'static str, String)> = Vec::new();

    checks.push((
        "版本".to_string(),
        "ok",
        format!("reticle {}", reticle_core::VERSION),
    ));
    checks.push((
        "平台".to_string(),
        "ok",
        format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
    ));

    // 数据目录可写性
    let root = paths::root_dir();
    let probe = root.join(".doctor-probe");
    let writable = paths::ensure_runtime_dirs()
        .and_then(|_| std::fs::write(&probe, b"ok"))
        .and_then(|_| std::fs::remove_file(&probe));
    match writable {
        Ok(()) => checks.push(("数据目录".to_string(), "ok", root.display().to_string())),
        Err(e) => checks.push((
            "数据目录".to_string(),
            "fail",
            format!("{} 不可写: {e}", root.display()),
        )),
    }

    // 内核（只探测一次：下面「记录版本 vs 当前版本」也复用它，避免重复一行日志）
    let mut kernel_failed = false;
    let detected = detect::detect_kernel(ctx.launch.kernel_path.as_deref());
    match &detected {
        Ok(k) => checks.push(("内核".to_string(), "ok", {
            let version = k.version.trim();
            if version.is_empty() || version.eq_ignore_ascii_case("unknown") {
                format!("{} ({})", k.path.display(), k.kind.as_str())
            } else {
                format!("{} ({}, v{})", k.path.display(), k.kind.as_str(), version)
            }
        })),
        Err(e) => {
            kernel_failed = true;
            checks.push(("内核".to_string(), "fail", e.to_string()));
        }
    }

    // 第二引擎 Obscura（0.10.0）：已装 → ok；未装 → warn（按需安装，不影响默认 Chromium）。
    match reticle_core::kernel::obscura::detect_path(ctx.launch.obscura_path.as_deref()) {
        Some(p) => {
            let v = reticle_core::kernel::obscura::read_version(&p);
            checks.push((
                "引擎（Obscura）".to_string(),
                "ok",
                format!("{} v{}（--engine obscura | auto 可用）", p.display(), v),
            ));
        }
        None => checks.push((
            "引擎（Obscura）".to_string(),
            "warn",
            "未安装，可用 `reticle engine install obscura` 按需安装".to_string(),
        )),
    }

    // GUI（审批通道）在线状态：心跳 5 秒内更新过才算在线。
    let control_dir = reticle_core::control::control_dir();
    let gui_online = reticle_core::control::gui_online(&control_dir);
    checks.push((
        "GUI".to_string(),
        if gui_online { "ok" } else { "warn" },
        format!(
            "{}（审批通道 {}；--approve gui 依赖它）",
            if gui_online { "在线" } else { "未运行" },
            control_dir.display()
        ),
    ));

    // 日志目录（结构化日志/排查用）
    checks.push((
        "日志目录".to_string(),
        "ok",
        paths::logs_dir().display().to_string(),
    ));

    // TTL 回收器：心跳文件 reaper.heartbeat 5 秒内更新过 = 在跑。没跑只是 warn ——
    // 单机手工场景下可以不用回收器，验收/部署场景由部署脚本负责拉起。
    let ttl_secs = reticle_core::reaper::ttl_from_env().as_secs();
    let reaper_hb = paths::root_dir().join("reaper.heartbeat");
    let hb_age = std::fs::metadata(&reaper_hb)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|d| d.as_secs())
        .unwrap_or(u64::MAX);
    let reaper_online = hb_age < 5;
    checks.push((
        "TTL 回收器".to_string(),
        if reaper_online { "ok" } else { "warn" },
        if reaper_online {
            format!("在线（TTL={ttl_secs}s，心跳 {}s 前）", hb_age)
        } else {
            format!("未运行（`reticle space reap` 常驻进程负责回收空闲内核；TTL={ttl_secs}s）")
        },
    ));

    // HTTP serve：先看 serve.json 登记的实例（自定义 `--port` 时 8787 仍是空闲的）。
    if let Some(serve) = crate::remote::discover() {
        let p = serve.port;
        checks.push((
            format!("HTTP {p}"),
            "ok",
            format!("serve 在运行（端口 {p}，serve.json）"),
        ));
    } else if let Ok(l) = std::net::TcpListener::bind(("127.0.0.1", 8787)) {
        checks.push((
            "HTTP 8787".to_string(),
            "warn",
            "空闲（serve 未运行）".to_string(),
        ));
        drop(l);
    } else {
        checks.push((
            "HTTP 8787".to_string(),
            "ok",
            "已被监听（serve 在运行或有其他程序占用）".to_string(),
        ));
    }

    // 已落盘的 Space 存活情况；顺带核对「记录的内核版本 vs 当前探测到的版本」
    let detected_version = detected.as_ref().ok().map(|k| k.version.clone());
    let spaces = SpaceState::list_all();
    if spaces.is_empty() {
        checks.push(("Space".to_string(), "warn", "还没有任何 Space".to_string()));
    }
    for space in spaces {
        let alive = reticle_core::kernel::is_alive(space.port, &space.ws_url).await;
        let attached = space.is_attached();
        // 活跃 Space 再做一次真实 CDP 探活（1s 超时）：is_alive 只看端口/实例 uuid，
        // 有时候内核还在、CDP 已经被别的东西占死，这种「假活」要报出来。
        let mut cdp_note = String::new();
        if alive && !space.ws_url.is_empty() {
            let probe = async {
                let client =
                    reticle_core::attach::probe_client(&space, Duration::from_secs(2)).await?;
                client
                    .browser_call("Browser.getVersion", Value::Null)
                    .await
                    .ok()
            };
            match tokio::time::timeout(Duration::from_secs(1), probe).await {
                Ok(Some(_)) => {}
                Ok(None) => cdp_note = " CDP 探活失败（端口通但命令不应答）".to_string(),
                Err(_) => cdp_note = " CDP 探活超时（1s）".to_string(),
            }
        }
        let status = if alive && cdp_note.is_empty() {
            "ok"
        } else {
            "warn"
        };
        let detail = format!(
            "pid={} port={} kernel={} v{} {}{}{}",
            space.pid,
            space.port,
            if space.kernel_kind.is_empty() {
                "?"
            } else {
                &space.kernel_kind
            },
            space.kernel_version,
            if attached { "[attached 接管] " } else { "" },
            if alive {
                "存活".to_string()
            } else if attached {
                "已失效（浏览器已退出；attach 不会自动重启，需要重新 connect）".to_string()
            } else {
                "已失效（下次命令会自动重启）".to_string()
            },
            cdp_note
        );
        checks.push((format!("Space {}", space.name), status, detail));
        if attached {
            // 接管的浏览器版本跟着用户浏览器走，不参与「托管内核版本漂移」检查。
            continue;
        }
        if space.kernel_kind == "obscura" {
            // Obscura 版本与 Chromium 不同源，不参与「托管内核版本漂移」比较。
            continue;
        }
        if let (Some(detected), false) = (
            &detected_version,
            space.kernel_version.is_empty() || space.kernel_version == "unknown",
        ) {
            if !detected.is_empty() && space.kernel_version != *detected {
                checks.push((
                    format!("Space {} 内核版本", space.name),
                    "warn",
                    format!(
                        "记录 {} / 当前 {}（版本漂移，CDP 行为可能不同；必要时 space close --purge 重建）",
                        space.kernel_version, detected
                    ),
                ));
            }
        }
    }

    let fail_count = checks.iter().filter(|c| c.1 == "fail").count();
    let warn_count = checks.iter().filter(|c| c.1 == "warn").count();
    let code = if kernel_failed {
        3
    } else if fail_count == 0 {
        0
    } else {
        1
    };
    // 三档结论：全部通过 / 通过（N 个警告） / 存在失败项。
    let status = if fail_count > 0 {
        "fail"
    } else if warn_count > 0 {
        "warn"
    } else {
        "ok"
    };
    let conclusion = match status {
        "ok" => "全部通过".to_string(),
        "warn" => format!("通过（{warn_count} 个警告）"),
        _ => format!("存在失败项（{fail_count} 个失败 / {warn_count} 个警告）"),
    };

    if ctx.json {
        let items: Vec<Value> = checks
            .iter()
            .map(|(name, status, detail)| json!({"name": name, "status": status, "detail": detail}))
            .collect();
        ctx.emit_json(&json!({
            "ok": code == 0,
            "status": status,
            "warn_count": warn_count,
            "fail_count": fail_count,
            "conclusion": conclusion,
            "version": reticle_core::VERSION,
            "checks": items,
        }));
    } else {
        let st = Style::detect();
        let kernel = detected
            .as_ref()
            .map(|k| {
                let version = k.version.trim();
                if version.is_empty() || version.eq_ignore_ascii_case("unknown") {
                    k.kind.as_str().to_string()
                } else {
                    format!("{} · v{}", k.kind.as_str(), version)
                }
            })
            .unwrap_or_else(|_| "未检测到".to_string());
        println!(
            "{}  {}   {}",
            st.bold(&st.accent("reticle")),
            st.muted(&format!("v{}", reticle_core::VERSION)),
            st.muted(&format!("内核 {kernel}"))
        );
        println!("{}", st.hr(78));
        for (name, status, detail) in &checks {
            let tag = match *status {
                "ok" => st.ok("PASS"),
                "warn" => st.accent("WARN"),
                _ => st.danger("FAIL"),
            };
            println!("{}  {}  {}", tag, st.pad(name, 22), st.muted(detail));
        }
        println!("{}", st.hr(78));
        let verdict = match status {
            "ok" => st.ok(&conclusion),
            "warn" => st.accent(&conclusion),
            _ => st.danger(&conclusion),
        };
        println!("{}  {}", st.muted("结论"), verdict);
    }
    Ok(code)
}
