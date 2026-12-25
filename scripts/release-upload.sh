#!/usr/bin/env bash
# release-upload.sh — 把大体积 Release 资产传上 GitHub，并逐个核对大小（+ digest）。
#
# 国内直连 GitHub 上传 700MB 级资产很慢/易断；本机通常有一台直连出口机
# （地址放 RETICLE_BUILD_HOST / RETICLE_BUILD_USER）。--via-host 会先 scp 过去，
# 让那台机器跑 gh release upload，再核对远端资产 size 与本地 sha256。
#
# 用法：
#   bash scripts/release-upload.sh --tag v0.6.0 --dir dist
#   bash scripts/release-upload.sh --tag v0.6.0 --dir dist --via-host "$RETICLE_BUILD_HOST"
#
# 选项：--tag <vX.Y.Z>（必填） --dir <dir>（默认 dist） --repo <owner/repo>
#       --via-host <host> --user <user> --files "a b c"
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
TAG=""
DIR="dist"
REPO="yudian0707-bot/reticle"
VIA=""
USER_="${RETICLE_BUILD_USER:-yudia}"
FILES=""
while [ $# -gt 0 ]; do
  case "$1" in
    --tag) TAG="$2"; shift 2 ;;
    --dir) DIR="$2"; shift 2 ;;
    --repo) REPO="$2"; shift 2 ;;
    --via-host) VIA="$2"; shift 2 ;;
    --user) USER_="$2"; shift 2 ;;
    --files) FILES="$2"; shift 2 ;;
    -h|--help) sed -n '2,14p' "$0"; exit 0 ;;
    *) echo "未知参数: $1" >&2; exit 2 ;;
  esac
done
[ -n "$TAG" ] || { echo "缺 --tag" >&2; exit 2; }
[ -d "$DIR" ] || { echo "资产目录不存在: $DIR" >&2; exit 2; }

# 资产清单：显式 --files，或目录下除 SHA256SUMS* 外的全部普通文件。
if [ -n "$FILES" ]; then
  LIST=()
  for f in $FILES; do LIST+=("$DIR/$f"); done
else
  LIST=()
  while IFS= read -r f; do
    case "$(basename "$f")" in SHA256SUMS*) continue ;; esac
    LIST+=("$f")
  done < <(find "$DIR" -maxdepth 1 -type f | sort)
fi
[ "${#LIST[@]}" -gt 0 ] || { echo "没有要上传的文件（$DIR）" >&2; exit 1; }

echo "== 本地资产 =="
for f in "${LIST[@]}"; do
  sz=$(wc -c < "$f" | tr -d ' ')
  sha=$(sha256sum "$f" | cut -d' ' -f1)
  echo "  $(basename "$f")  $sz B  $sha"
done

if [ -z "$VIA" ]; then
  echo "== 本地 gh release upload =="
  gh release upload "$TAG" "${LIST[@]}" --clobber --repo "$REPO"
else
  echo "== 经 $USER_@$VIA 上传 =="
  RREMOTE="reticle-upload-$TAG"
  ssh "$USER_@$VIA" "mkdir -p \"$RREMOTE\"" || { echo "ssh $USER_@$VIA 不可达" >&2; exit 3; }
  for f in "${LIST[@]}"; do scp -q "$f" "$USER_@$VIA:$RREMOTE/"; done
  # 远端：gh release upload；远端没登录 gh 时直接报错退出。
  ssh "$USER_@$VIA" "cd \"$RREMOTE\" && gh release upload \"$TAG\" * --clobber --repo \"$REPO\""
fi

echo "== 核对远端资产（size / digest）=="
VIEW_FILE="$(mktemp)"
fetch_view() {
  gh release view "$TAG" --repo "$REPO" --json assets > "$VIEW_FILE" 2>/dev/null
}
if ! fetch_view && [ -n "$VIA" ]; then
  ssh "$USER_@$VIA" "gh release view \"$TAG\" --repo \"$REPO\" --json assets" > "$VIEW_FILE" 2>/dev/null || true
fi
python - "$VIEW_FILE" "${LIST[@]}" <<'PY'
import hashlib, json, os, sys
view, files = sys.argv[1], sys.argv[2:]
try:
    assets = json.load(open(view, encoding="utf-8")).get("assets", [])
except Exception:
    print("  无法读取远端资产列表（gh release view 失败）")
    sys.exit(4)
remote = {a["name"]: a for a in assets}
bad = 0
for path in files:
    name = os.path.basename(path)
    size = os.path.getsize(path)
    sha = hashlib.sha256(open(path, "rb").read()).hexdigest()
    a = remote.get(name)
    if not a:
        print(f"  [MISSING] {name}")
        bad += 1
        continue
    ok = int(a.get("size", -1)) == size
    digest = (a.get("digest") or "").replace("sha256:", "")
    if digest and digest != sha:
        ok = False
    print(f"  [{'OK' if ok else 'MISMATCH'}] {name}  local={size}  remote={a.get('size')}" + (f"  digest={'match' if digest == sha else 'n/a'}" if digest else ""))
    bad += 0 if ok else 1
sys.exit(0 if bad == 0 else 1)
PY
RC=$?
if [ -n "$VIA" ]; then
  ssh "$USER_@$VIA" "rm -rf \"reticle-upload-$TAG\"" >/dev/null 2>&1 || true
fi
rm -f "$VIEW_FILE"
if [ "$RC" != 0 ]; then echo "资产核对未通过" >&2; exit 1; fi
echo "全部资产已在 Release $TAG 上（size 一致）。"
