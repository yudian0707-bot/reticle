#!/usr/bin/env python3
"""agent-browser MCP 验收客户端（只用标准库）。

任务：
  hn       走 MCP 抓 HN 首页前 10 条标题，并用 urllib 直接抓 HTML 做独立核对
  allowlist 用受限 allowlist 启动 server，验证 allowlist 外域名被拒
  parity   对照 CLI `--json` 与 MCP 的返回值（同一页面同一表达式）
  tools    在本地确定性站点上逐个调用 12 个工具

用法：
  python mcp_client.py --exe agent-browser.exe --chrome msedge.exe --task hn
输出：最后一行是单行 JSON（供 PowerShell 断言），退出码 0/1。
"""

import argparse
import html
import json
import queue
import re
import subprocess
import sys
import threading
import time
import urllib.request

HN_URL = "https://news.ycombinator.com/"
TITLES_JS = "Array.from(document.querySelectorAll('span.titleline > a')).slice(0,10).map(a => a.textContent.trim())"


class MCP:
    """最小 MCP stdio 客户端。"""

    def __init__(self, exe, extra_args):
        self.proc = subprocess.Popen(
            [exe, "mcp"] + list(extra_args),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            bufsize=1,
        )
        self.next_id = 0
        self.lines = queue.Queue()
        self.stderr = []
        threading.Thread(target=self._reader, daemon=True).start()
        threading.Thread(target=self._drain_stderr, daemon=True).start()
        self.notify("notifications/initialized", {})

    def _reader(self):
        for line in self.proc.stdout:
            line = line.strip()
            if line:
                self.lines.put(line)

    def _drain_stderr(self):
        for line in self.proc.stderr:
            self.stderr.append(line.rstrip())
            if len(self.stderr) > 500:
                self.stderr.pop(0)

    def _write(self, payload):
        self.proc.stdin.write(json.dumps(payload, ensure_ascii=False) + "\n")
        self.proc.stdin.flush()

    def request(self, method, params=None, timeout=120):
        self.next_id += 1
        rid = self.next_id
        self._write({"jsonrpc": "2.0", "id": rid, "method": method, "params": params or {}})
        deadline = time.time() + timeout
        while True:
            remaining = deadline - time.time()
            if remaining <= 0:
                raise TimeoutError("MCP 请求超时: " + method)
            try:
                line = self.lines.get(timeout=remaining)
            except queue.Empty:
                raise TimeoutError("MCP 请求超时: " + method)
            msg = json.loads(line)
            if msg.get("id") == rid:
                if "error" in msg:
                    raise RuntimeError(msg["error"].get("message", "MCP error"))
                return msg.get("result", {})

    def notify(self, method, params=None):
        self._write({"jsonrpc": "2.0", "method": method, "params": params or {}})

    def initialize(self):
        return self.request(
            "initialize",
            {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {"name": "ab-acceptance", "version": "1.0"},
            },
        )

    def list_tools(self):
        return self.request("tools/list", {}).get("tools", [])

    def call(self, name, arguments=None, timeout=120):
        result = self.request(
            "tools/call", {"name": name, "arguments": arguments or {}}, timeout=timeout
        )
        content = result.get("content") or []
        text = ""
        image = None
        for item in content:
            if item.get("type") == "text" and not text:
                text = item.get("text", "")
            elif item.get("type") == "image":
                image = item.get("data")
        try:
            body = json.loads(text)
        except Exception:
            body = {"raw": text}
        body["_isError"] = bool(result.get("isError"))
        if image:
            body["_image"] = image
        return body

    def close(self):
        try:
            self.proc.stdin.close()
        except Exception:
            pass
        try:
            self.proc.wait(timeout=5)
        except Exception:
            self.proc.kill()


def fetch_hn_titles(retries=3):
    last = None
    for attempt in range(retries):
        try:
            return _fetch_hn_titles_once()
        except Exception as exc:  # noqa: BLE001 - 网络抖动要重试
            last = exc
            time.sleep(2)
    raise last


def _fetch_hn_titles_once():
    req = urllib.request.Request(
        HN_URL, headers={"User-Agent": "Mozilla/5.0 agent-browser-acceptance"}
    )
    with urllib.request.urlopen(req, timeout=30) as resp:
        body = resp.read().decode("utf-8", "replace")
    raw = re.findall(r'<span class="titleline"><a [^>]*>(.*?)</a>', body, re.S)
    titles = []
    for item in raw[:10]:
        text = re.sub(r"<[^>]+>", "", item)
        titles.append(html.unescape(text).strip())
    return titles


def task_hn(args):
    # HN 首页是活页面：抓取窗口内可能更新（实测 3 次里有 1 次）。前后各抓一次，
    # 只要 DOM 读到的 10 条与其中一次一致就算匹配。
    manual_before = None
    manual_error = None
    try:
        manual_before = fetch_hn_titles()
    except Exception as exc:  # noqa: BLE001 - 网络失败不阻断 skill 流程验证
        manual_error = repr(exc)
    mcp = MCP(args.exe, args.server_args)
    try:
        mcp.initialize()
        tools = [t["name"] for t in mcp.list_tools()]
        opened = mcp.call("open", {"url": HN_URL})
        evaluated = mcp.call("evaluate", {"expression": TITLES_JS})
        snapshot = mcp.call("snapshot", {"format": "text"})
        tabs = mcp.call("tabs", {})
        spaces = mcp.call("spaces", {})
        raw = mcp.call(
            "cdp_raw",
            {"method": "Runtime.evaluate", "params": {"expression": "1+1", "returnByValue": True}},
        )
    finally:
        mcp.close()

    manual_after = None
    try:
        manual_after = fetch_hn_titles()
    except Exception as exc:  # noqa: BLE001
        manual_error = manual_error or repr(exc)
    titles = evaluated.get("value") if isinstance(evaluated.get("value"), list) else []
    manual = manual_before if titles == manual_before else (manual_after or manual_before)
    snap_text = snapshot.get("text", "")
    # snapshot 的 text 格式会把名字里的双引号转义成 \"（`link "10 years after \"stop...\""`），
    # 所以拿原始标题直接 find 永远找不到带引号的那条。这里按同一规则转义后再比对——
    # 断言本身不放宽（仍然要求每条都出现且在 snapshot 里保持顺序）。
    positions = [snap_text.find(t.replace('"', '\\"')) for t in titles]
    if any(p < 0 for p in positions):
        # 兜底：极少数标题可能不含引号差异，用原文再找一次（两者任一命中即可）
        positions = [
            p if p >= 0 else snap_text.find(t)
            for p, t in zip(positions, titles)
        ]
    in_snapshot = all(p >= 0 for p in positions) and positions == sorted(positions)
    flow_ok = bool(titles) and in_snapshot and opened.get("ok") and snapshot.get("ok") \
        and tabs.get("count", 0) >= 1 and spaces.get("ok") \
        and raw.get("result", {}).get("result", {}).get("value") == 2
    result = {
        "ok": flow_ok and manual is not None and titles == manual,
        "flow_ok": flow_ok,
        "manual_error": manual_error,
        "task": "hn",
        "tool_count": len(tools),
        "titles": titles,
        "manual": manual,
        "titles_match_manual": titles == manual,
        "titles_in_snapshot_in_order": in_snapshot,
        "tabs": tabs.get("count"),
        "spaces": spaces.get("count"),
        "cdp_raw_value": raw.get("result", {}).get("result", {}).get("value"),
        "stderr_tail": mcp.stderr[-3:],
    }
    return result


def task_allowlist(args):
    mcp = MCP(args.exe, list(args.server_args) + ["--allow-domain", "127.0.0.1"])
    try:
        mcp.initialize()
        allowed = mcp.call("open", {"url": args.local_url})
        blocked = mcp.call("open", {"url": "https://example.com/"})
    finally:
        mcp.close()
    result = {
        "ok": allowed.get("ok") is True
        and blocked.get("_isError") is True
        and blocked.get("kind") == "blocked"
        and blocked.get("exit_code") == 5,
        "task": "allowlist",
        "allowed_ok": allowed.get("ok"),
        "blocked_is_error": blocked.get("_isError"),
        "blocked_kind": blocked.get("kind"),
        "blocked_exit_code": blocked.get("exit_code"),
        "blocked_error": blocked.get("error"),
    }
    return result


def cli_json(exe, chrome, space, args, timeout=120):
    cmd = [exe, "--chrome", chrome, "--headless", "--json", "--space", space] + args
    out = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", timeout=timeout)
    for line in reversed(out.stdout.strip().splitlines()):
        try:
            return json.loads(line)
        except Exception:
            continue
    return {"ok": False, "error": out.stdout + out.stderr}


def task_parity(args):
    expression = "({title: document.title, n: document.querySelectorAll('a').length})"
    mcp = MCP(args.exe, args.server_args)
    try:
        mcp.initialize()
        mcp.call("open", {"url": args.local_url})
        via_mcp = mcp.call("evaluate", {"expression": expression})
        via_mcp_tabs = mcp.call("tabs", {})
    finally:
        mcp.close()
    via_cli = cli_json(args.exe, args.chrome, args.space, ["open", args.local_url])
    via_cli_eval = cli_json(args.exe, args.chrome, args.space, ["evaluate", expression])
    via_cli_tabs = cli_json(args.exe, args.chrome, args.space, ["tabs"])
    result = {
        # 标签总数会被并发操作/历史 tab 干扰；一致性看的是「同一表达式返回值逐字段相等」，
        # 两边都至少能看到 1 个 tab 即可。
        "ok": via_mcp.get("value") == via_cli_eval.get("value")
        and via_mcp_tabs.get("count", 0) >= 1
        and via_cli_tabs.get("count", 0) >= 1,
        "task": "parity",
        "mcp_value": via_mcp.get("value"),
        "cli_value": via_cli_eval.get("value"),
        "mcp_tabs": via_mcp_tabs.get("count"),
        "cli_tabs": via_cli_tabs.get("count"),
        "cli_open_url": via_cli.get("url"),
    }
    return result


def task_tools(args):
    """在本地确定性站点上覆盖 type/click/wait_for/scroll/screenshot/cdp_raw。"""
    base = args.local_url.rstrip("/")
    mcp = MCP(args.exe, args.server_args)
    try:
        mcp.initialize()
        mcp.call("open", {"url": base + "/"})
        typed = mcp.call("type", {"target": "input#username", "text": "demo"})
        mcp.call("type", {"target": "input#password", "text": "demo"})
        clicked = mcp.call("click", {"target": "input[type=submit]"})
        waited = mcp.call("wait_for", {"selector": "a[href='/logout']", "timeout_ms": 5000})
        scrolled = mcp.call("scroll", {"direction": "down"})
        shot = mcp.call("screenshot", {})
        pressed = mcp.call("press", {"key": "Escape"})
        mcp.call("open", {"url": base + "/danger"})
        danger = mcp.call("click", {"target": "#danger-submit"})
        approved = mcp.call("click", {"target": "#danger-submit", "approve": True})
    finally:
        mcp.close()
    result = {
        "ok": typed.get("ok")
        and clicked.get("ok")
        and waited.get("ok")
        and scrolled.get("ok")
        and shot.get("ok")
        and len(shot.get("_image", "")) > 100
        and pressed.get("ok")
        and danger.get("_isError") is True
        and danger.get("exit_code") == 5
        and approved.get("ok"),
        "task": "tools",
        "typed": typed.get("ok"),
        "clicked": clicked.get("ok"),
        "waited": waited.get("ok"),
        "scrolled": scrolled.get("ok"),
        "screenshot_bytes": shot.get("bytes"),
        "pressed": pressed.get("ok"),
        "danger_blocked": danger.get("exit_code"),
        "danger_approved": approved.get("ok"),
    }
    return result


TASKS = {"hn": task_hn, "allowlist": task_allowlist, "parity": task_parity, "tools": task_tools}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--exe", required=True)
    parser.add_argument("--chrome", default="")
    parser.add_argument("--space", default="s4")
    parser.add_argument("--task", required=True, choices=sorted(TASKS))
    parser.add_argument("--local-url", default="http://127.0.0.1:18097")
    parser.add_argument("--allow-domain", action="append", default=[])
    args = parser.parse_args()

    # server 的公共参数；--chrome 只在显式给出时传（避免空字符串被当成路径）
    base = ["--headless", "--space", args.space]
    if args.chrome:
        base += ["--chrome", args.chrome]
    for domain in args.allow_domain:
        base += ["--allow-domain", domain]
    args.server_args = base
    if not args.chrome:
        parser.error("--chrome 必须显式指定（.22 上同时有 Chrome 与 Edge）")

    try:
        result = TASKS[args.task](args)
    except Exception as exc:  # noqa: BLE001 - 验收要拿到可读失败
        result = {"ok": False, "task": args.task, "error": repr(exc)}
    print(json.dumps(result, ensure_ascii=False))
    return 0 if result.get("ok") else 1


if __name__ == "__main__":
    sys.exit(main())
