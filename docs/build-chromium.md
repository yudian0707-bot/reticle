# 自编 Chromium 内核（reticle kernel）

本文件记录 **怎么在 1 号电脑（`ssh <build-user>@<build-host>`（`$RETICLE_BUILD_USER@$RETICLE_BUILD_HOST`））上编出 reticle 自带的 Chromium 内核**，
以及产物怎么打包进安装包。日检用它判断「宿主 Chrome 与内核差几个大版本」「该不该重编」。

- 当前内核：**Chromium 162.0.8227.0**（`chrome.exe` 3.9 MB / `chrome.dll` 466 MB / `chrome_renderer.dll` 350 MB）
- 最近一次构建：2026-12-20，`autoninja` 85,000 步、`-j 6`、**5 小时 31 分**，产物 staging 后 929 MB（zip 399 MB）
- 触发条件：宿主 Chrome 大版本差 ≥ 2、Chromium 出高危安全版本、或 `tests/stress.sh` 在宿主新内核上失败（见 `docs/MAINTENANCE.md` §4）

## 1. 机器与目录

| 项 | 值 |
|---|---|
| 构建机 | `<build-host>`（由 `RETICLE_BUILD_HOST` 指定；Ryzen 7 5800H / 16 GB，C 盘需 ≥ 120 GB 空闲） |
| 源码 | `C:\chromium\src`（depot_tools 在 `C:\chromium\depot_tools`） |
| 构建目录 | `C:\chromium\src\out\slim` |
| 产物分发 | `C:\chromium\dist\reticle-win-x64\` → `reticle-win-x64.zip` |

## 2. 环境

```
DEPOT_TOOLS_WIN_TOOLCHAIN=0
GYP_MSVS_OVERRIDE_PATH=C:\BuildTools
```

- **VS Build Tools 17.14.47**（只装 C++ 桌面生成工具 + Windows SDK，不装完整 VS）
- **Windows SDK `10.0.28000.0`**（`winget install Microsoft.WindowsSDK.10.0.28000`）
- `.22` 上 `aka.ms` 的 DNS 解析不了（WinInet 12007）：在 `hosts` 里写 `23.209.218.9 aka.ms` 再下 depot_tools / 依赖。
- **`git config --global core.autocrlf false`**：否则整个 Chromium 被转成 CRLF，`tld_cleanup` 会崩。

## 3. args.gn（`out\slim\args.gn`）

```gn
is_debug = false
is_component_build = false
is_official_build = false
symbol_level = 0
blink_symbol_level = 0
v8_symbol_level = 0
use_thin_lto = false
chrome_pgo_phase = 0
enable_widevine = false
enable_remoting = false
treat_warnings_as_errors = false
```

> `enable_nacl` 在新版本已无效果（会告警），不要写。
> 这块的目标是「能跑 + 体积可控 + 指纹干净」，不是官方发行版；PGO / 符号 / Widevine 都关掉。

## 4. 源码补丁（必须改，否则编不过 / 编出来不对）

1. `build\vs_toolchain.py`
   - `SDK_VERSION = '10.0.28000.0'`
   - 依赖列表里加 `('dbghelp.dll', True)`
2. `build\toolchain\win\setup_toolchain.py`
   - SDK 版本写 `10.0.28000.0`
3. `net\base\registry_controlled_domains\effective_tld_names.dat`
   - 必须是 **LF** 行尾（被 autocrlf 转过就 `dos2unix` 转回来）

## 5. 构建

```bat
cd C:\chromium\src
gclient runhooks
gn gen out\slim
autoninja -C out\slim -j 6 chrome
```

- 长任务走计划任务 / 批处理包一层（`AB_BUILD` + `build22.cmd`），不要挂在 ssh 会话里（ssh 断了就没了）。
- 参考耗时：85k 步 / 5h31m（`-j 6`，16 GB 内存）。内存更大的机器可以调高 `-j`。

## 6. 产物与打包（两个必踩的坑）

产物清单：`chrome.exe`、`chrome.dll`、`chrome_renderer.dll`、`*.pak`、`locales\`、`icudtl.dat`、`v8_context_snapshot.bin` 等。
拷到 `C:\chromium\dist\reticle-win-x64\kernel\` 时**必须**：

1. **带上 version manifest**
   漏 `162.0.8227.0.manifest` → 启动即 **并行配置错误 14001**（`chrome.exe` 双击没反应）。
2. **补沙箱 SID 的读权限**

```bat
icacls kernel /grant *S-1-15-2-1:(OI)(CI)(RX) /T /Q
```

   漏这步 → 报 **`Sandbox cannot access executable`**（headless 起不来，但 headful 可能能开，容易误判）。
   zip 里同时放一个 `kernel-permissions.cmd`，安装器 `[Run]` 阶段自动执行一次。

## 7. 验收（编完必须跑）

```bash
# 1) 版本指纹
kernel\chrome.exe --version            # → Chromium 162.0.8227.0

# 2) 用自编内核跑一遍
reticle --chrome <kernel>\chrome.exe --space k162 --headless open https://example.com
reticle --space k162 title             # → Example Domain

# 3) 指纹一致性（headful，1 号电脑桌面）
#    bot.sannysoft.com 58/58；nowsecure.nl 与官方 Chrome 同页；UA 里 Chrome/162.0.8227.0
```

## 8. 失败排查（按出现频率）

| 症状 | 原因 | 处理 |
|---|---|---|
| 启动报 14001（并行配置错误） | `kernel\` 里缺 `162.0.8227.0.manifest` | 从 `out\slim` 补拷 manifest |
| `Sandbox cannot access executable` | `kernel\` 缺 `S-1-15-2-1` ACL | 跑 `icacls ... /grant *S-1-15-2-1:(OI)(CI)(RX) /T` |
| `tld_cleanup` 崩 / 编译早期失败 | 源码被 autocrlf 转成 CRLF | `core.autocrlf false` + 把 `effective_tld_names.dat` 转回 LF |
| `vs_toolchain.py` 报找不到 SDK | 安装的 SDK 版本与脚本写死的不一致 | 改 `vs_toolchain.py` / `setup_toolchain.py` 的版本号 |
| 编译中途 OOM / 卡死 | `-j` 太高 | 降到 `-j 6`（16 GB 内存的实测值） |

## 9. 发布侧约定

- 安装包版本与内核版本是两件事：`reticle` 版本走 `Cargo.toml`，内核版本只在 `kernel\` 里。
- 安装器把内核装到 `%LOCALAPPDATA%\Programs\reticle\kernel\`，并设 `RETICLE_KERNEL` 指向 `chrome.exe`；
  用户可用 `--chrome` 或 `RETICLE_KERNEL` 覆盖。
- 换内核后必须在 0.1.0 那种「干净机器」流程里跑一次「装 → 用自带内核开 example.com → 卸」。
