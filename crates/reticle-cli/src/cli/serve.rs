use super::*;
use reticle_core::error::Result;
use reticle_core::kernel::detect;
use reticle_core::paths;

pub(crate) async fn serve(ctx: &Ctx, port: u16, token: Option<String>) -> Result<u8> {
    println!(
        "reticle {} · http://127.0.0.1:{port}",
        reticle_core::VERSION
    );
    match detect::detect_kernel(ctx.launch.kernel_path.as_deref()) {
        Ok(k) => println!(
            "内核: {} ({}, {})",
            k.path.display(),
            k.kind.as_str(),
            k.version
        ),
        Err(e) => println!("内核: 未探测到（浏览器类命令会以退出码 3 失败）: {e}"),
    }
    println!(
        "鉴权: {}",
        match token.as_deref() {
            Some(_) => "Bearer token（/health 除外）",
            None => "无",
        }
    );
    println!("数据目录: {}", paths::root_dir().display());

    reticle_api::serve(reticle_api::ServeConfig {
        port,
        token,
        launch: ctx.launch.clone(),
    })
    .await?;
    Ok(0)
}
