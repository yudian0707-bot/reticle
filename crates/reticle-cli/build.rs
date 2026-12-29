//! Windows 版本资源：给 reticle.exe 嵌入 VS_VERSION_INFO + assets/icon.ico。
//!
//! FileVersion / ProductVersion 跟 Cargo.toml 的 version 走（`reticle --version` 一致），
//! 这样资源管理器 / PowerShell `VersionInfo.FileVersion` 与安装脚本都能读到真实版本。

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let icon = manifest_dir.join("../../assets/icon.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let ver = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    let nums: Vec<u16> = ver
        .split(['.', '-'])
        .take(4)
        .map(|p| p.parse::<u16>().unwrap_or(0))
        .collect();
    let get = |i: usize| nums.get(i).copied().unwrap_or(0);
    let tuple = format!("{}, {}, {}, {}", get(0), get(1), get(2), get(3));
    let full = format!("{}.{}.{}.{}", get(0), get(1), get(2), get(3));
    let icon_fwd = icon
        .display()
        .to_string()
        .replace(std::path::MAIN_SEPARATOR, "/");
    let rc = format!(
        r#"1 VERSIONINFO
FILEVERSION {tuple}
PRODUCTVERSION {tuple}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "reticle"
      VALUE "FileDescription", "reticle - the browser an agent can aim"
      VALUE "FileVersion", "{full}"
      VALUE "InternalName", "reticle"
      VALUE "OriginalFilename", "reticle.exe"
      VALUE "ProductName", "reticle"
      VALUE "ProductVersion", "{full}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 1200
  END
END
1 ICON "{icon_fwd}"
"#
    );
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default());
    let out = out_dir.join("reticle.rc");
    // rc.exe 对非 ASCII 路径不可靠（仓库路径常含中文）→ 把图标拷进 OUT_DIR 用相对文件名引用。
    let local_icon = out_dir.join("reticle_icon.ico");
    let rc = rc.replace(
        &format!("1 ICON \"{icon_fwd}\""),
        "1 ICON \"reticle_icon.ico\"",
    );
    let _ = std::fs::copy(&icon, &local_icon);
    if std::fs::write(&out, rc).is_ok() {
        let res = embed_resource::compile(&out, embed_resource::NONE);
        if !matches!(res, embed_resource::CompilationResult::Ok) {
            println!("cargo:warning=embed-resource: {res}");
        }
    }
}
