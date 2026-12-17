"""Model Context Protocol for AI agents (Claude, Cursor, ...): ``POST /mcp``, and ``--mcp`` over stdio.

Same tools and behaviour as the standalone app (standalone/src/server.rs, ``mcp``): both read the
list from ui/mcp-tools.json. Each tool is one or more calls to this app's own API, made in-process;
``{key}`` in a path comes from the arguments or the previous answer.
"""

from __future__ import annotations

import asyncio
import base64
import json
import sys
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any, Optional
from urllib.parse import quote

import httpx

from . import __version__

VERSIONS = ("2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05")
EDITION = "browser"
_spec: Optional[dict] = None


_static = Path(".")


def spec(static: Path) -> dict:
    global _spec, _static
    _static = static
    if _spec is None:
        _spec = json.loads((static / "mcp-tools.json").read_text(encoding="utf-8"))
    return _spec


def _reply(mid: Any, result: Any) -> dict:
    return {"jsonrpc": "2.0", "id": mid, "result": result}


def _error(mid: Any, code: int, message: str) -> dict:
    return {"jsonrpc": "2.0", "id": mid, "error": {"code": code, "message": message}}


def in_edition(tool: dict) -> bool:
    """Whether a tool in mcp-tools.json runs in this edition: no ``editions`` list means both."""
    return EDITION in tool.get("editions", [EDITION])


def toolsets(app: Any, query: Optional[str]) -> Optional[list[str]]:
    """The tool groups an agent gets: ``?toolsets=a,b`` on the /mcp address, else *Settings › AI
    agents*, else all of them (None). Groups marked ``always`` are always included."""
    if query is not None:
        chosen = [s.strip() for s in query.split(",") if s.strip()]
    else:
        saved = (app.state.s.store.load().get("settings") or {}).get("mcp_toolsets")
        chosen = [s for s in saved if isinstance(s, str)] if isinstance(saved, list) else []
    return chosen or None


def listed(s: dict, chosen: Optional[list[str]]) -> list[dict]:
    always = {k for k, v in s.get("toolsets", {}).items() if v.get("always")}
    return [{k: t[k] for k in ("name", "description", "inputSchema")} for t in s["tools"]
            if in_edition(t) and (chosen is None or t.get("toolset") in always or t.get("toolset") in chosen)]


def choosable_toolsets(s: dict) -> list[dict]:
    """The groups of tools a user can turn on or off in Settings › AI agents (those with tools in this edition)."""
    return [{"id": k, "title": v.get("title")} for k, v in s.get("toolsets", {}).items()
            if not v.get("always") and any(t.get("toolset") == k and in_edition(t) for t in s["tools"])]


def find(s: dict, name: Any) -> Optional[dict]:
    """A tool by its name, or by the name it had before the tools were grouped (kept for one release)."""
    return next((t for t in s["tools"] if t["name"] == name), None) or next((t for t in s["tools"] if name in t.get("aliases", [])), None)


async def handle(msg: Any, app: Any, static: Path, query: Optional[str] = None) -> Optional[dict]:
    """One JSON-RPC message -> the answer, or None for a notification."""
    if not isinstance(msg, dict):
        return _error(None, -32600, "Send one JSON-RPC message at a time")
    if "id" not in msg:
        return None
    mid, method, params = msg["id"], msg.get("method"), msg.get("params") or {}
    s = spec(static)
    if method == "initialize":
        asked = params.get("protocolVersion")
        return _reply(mid, {"protocolVersion": asked if asked in VERSIONS else VERSIONS[0], "capabilities": {"tools": {}},
                            "instructions": s["instructions"], "serverInfo": {"name": "idevbench", "version": __version__}})
    if method == "ping":
        return _reply(mid, {})
    if method == "tools/list":
        return _reply(mid, {"tools": listed(s, toolsets(app, query))})
    if method == "tools/call":
        tool = find(s, params.get("name"))
        if tool is None:
            return _error(mid, -32602, f"Unknown tool '{params.get('name')}'")
        if not in_edition(tool):
            return _reply(mid, {"content": [_text(UNAVAILABLE)], "isError": True})
        args = params.get("arguments") if isinstance(params.get("arguments"), dict) else {}
        try:
            content = await run(tool, dict(args), app)
        except _ToolError as e:
            return _reply(mid, {"content": [_text(str(e))], "isError": True})
        result: dict = {"content": content}
        # JSON results also go out as structured content (the text copy is for older clients).
        if content and content[0].get("type") == "text":
            try:
                structured = json.loads(content[0]["text"])
            except ValueError:
                structured = None
            if isinstance(structured, dict):
                result["structuredContent"] = structured
        return _reply(mid, result)
    return _error(mid, -32601, f"Method not found: {method}")


UNAVAILABLE = "This tool is only in the standalone app (iDevBench.exe), not in the browser edition."


class _ToolError(Exception):
    pass


def _text(v: Any) -> dict:
    return {"type": "text", "text": v if isinstance(v, str) else json.dumps(v, indent=2, ensure_ascii=False)}


async def run(tool: dict, args: dict, app: Any) -> list:
    steps = tool["call"]
    if steps[0][0] == "GUIDE":
        return [_text(_static.joinpath("mcp-guide.md").read_text(encoding="utf-8"))]
    if steps[0][0] == "WAIT":
        ms = min(int(args.get("ms") or 1000), 10000)
        await asyncio.sleep(ms / 1000)
        return [_text(f"Waited {ms} ms.")]
    answers: list = []
    transport = httpx.ASGITransport(app=app)
    async with httpx.AsyncClient(transport=transport, base_url="http://127.0.0.1", timeout=120) as client:
        for i, step in enumerate(steps):
            method, path = step[0], step[1]
            while "{" in path:
                a, b = path.index("{"), path.index("}")
                key = path[a + 1 : b]
                v = args.pop(key, None) if i == 0 else None
                if v is None and answers and isinstance(answers[-1], dict):
                    v = answers[-1].get(key)
                if v is None:
                    raise _ToolError(f"'{key}' is missing")
                path = path[:a] + quote(str(v), safe="") + path[b + 1 :]
            # The tool's arguments go to the first call: as the query of a GET, else merged into its body.
            body = dict(step[2]) if len(step) > 2 else {}
            if i == 0 and method == "GET":
                r = await client.get(path, params={k: v if isinstance(v, str) else json.dumps(v) for k, v in args.items()})
            else:
                if i == 0:
                    body.update(args)
                r = await client.request(method, path, json=body)
            kind = r.headers.get("content-type", "")
            if kind.startswith("image/") and r.is_success:
                return [{"type": "image", "data": base64.b64encode(r.content).decode(), "mimeType": kind}]
            try:
                v = r.json()
            except ValueError:
                v = r.text
            if not r.is_success:
                if not (isinstance(v, dict) and isinstance(v.get("detail"), str)):
                    raise _ToolError(f"HTTP {r.status_code}: {v}")
                # Errors that say more (an action's outcome, candidates to choose from) pass it on.
                more = {k: x for k, x in v.items() if k != "detail"}
                raise _ToolError(v["detail"] + ("\n" + json.dumps(more, ensure_ascii=False, separators=(",", ":")) if more else ""))
            answers.append(v)
    returns = tool.get("returns")
    out = {k: answers[returns[0]].get(k) for k in returns[1]} if returns else answers[-1]
    return [_text(out)]


def command(host: str) -> dict:
    """How AI apps reach this app: the /mcp address (from the address the page used) and the program
    to start for apps that only start programs (``--mcp``, which passes messages to this app)."""
    port = host.rsplit(":", 1)[1] if ":" in host else ""
    extra = ["--port", port] if port.isdigit() and port not in ("8765", "8766") else []
    if getattr(sys, "frozen", False):
        return {"url": f"http://{host}/mcp", "command": sys.executable, "args": ["--mcp", *extra], "env": {}}
    browser_dir = str(Path(__file__).resolve().parents[1])
    return {"url": f"http://{host}/mcp", "command": sys.executable, "args": ["-m", "spoofer", "--mcp", *extra], "env": {"PYTHONPATH": browser_dir}}


def claude_desktop_configs() -> list[Path]:
    """Claude Desktop's config files: %APPDATA%\\Claude (or the Microsoft Store copy's), ~/Library/Application Support/Claude, ~/.config/Claude."""
    import os

    name = "claude_desktop_config.json"
    if os.environ.get("SPOOFER_CLAUDE_DESKTOP_DIR"):
        return [Path(os.environ["SPOOFER_CLAUDE_DESKTOP_DIR"]) / name]
    if sys.platform == "win32":
        dirs = [Path(os.environ.get("APPDATA", Path.home() / "AppData" / "Roaming")) / "Claude"]
        packages = Path(os.environ.get("LOCALAPPDATA", Path.home() / "AppData" / "Local")) / "Packages"
        if packages.is_dir():
            dirs += [p / "LocalCache" / "Roaming" / "Claude" for p in packages.glob("Claude_*")]
    elif sys.platform == "darwin":
        dirs = [Path.home() / "Library" / "Application Support" / "Claude"]
    else:
        dirs = [Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config")) / "Claude"]
    existing = [d / name for d in dirs if d.exists()]
    return existing or [dirs[0] / name]


def add_to_claude_desktop(host: str) -> list[str]:
    """Adds this app to Claude Desktop's MCP servers, keeping everything else in its config."""
    cmd = command(host)
    entry = {"command": cmd["command"], "args": cmd["args"], **({"env": cmd["env"]} if cmd["env"] else {})}
    written = []
    for path in claude_desktop_configs():
        cfg: Any = {}
        if path.exists() and path.read_text(encoding="utf-8").strip():
            try:
                cfg = json.loads(path.read_text(encoding="utf-8"))
            except ValueError:
                raise ValueError(f"Claude Desktop's settings file can't be read, so it was left alone: {path}") from None
        if not isinstance(cfg, dict):
            raise ValueError(f"Claude Desktop's settings file has an unexpected shape, so it was left alone: {path}")
        if not isinstance(cfg.get("mcpServers"), dict):
            cfg["mcpServers"] = {}
        cfg["mcpServers"]["idevbench"] = entry
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp = path.with_suffix(".json.tmp")
        tmp.write_text(json.dumps(cfg, indent=2), encoding="utf-8")
        tmp.replace(path)
        written.append(str(path))
    return written


def bridge(port: Optional[int], tools: Optional[str] = None) -> None:
    """``--mcp``: for AI apps that start MCP servers as programs (Claude Desktop and others). Passes each
    message from stdin to the running app's /mcp and prints the answer; the app must be open.
    ``--tools location,screen`` offers only those groups of tools (``toolsets`` in mcp-tools.json)."""
    urls = [f"http://127.0.0.1:{port}/mcp"] if port else ["http://127.0.0.1:8766/mcp", "http://127.0.0.1:8765/mcp"]
    if tools:
        urls = [f"{u}?toolsets={quote(tools, safe='')}" for u in urls]
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    for line in sys.stdin:
        if not line.strip():
            continue
        answer = None
        for url in urls:
            req = urllib.request.Request(url, data=line.encode(), method="POST",
                                         headers={"Content-Type": "application/json", "Accept": "application/json, text/event-stream"})
            try:
                with opener.open(req, timeout=300) as r:
                    answer = r.read().decode()
                break
            except urllib.error.HTTPError as e:
                answer = e.read().decode()
                break
            except OSError:
                continue
        if answer is None:
            try:
                msg = json.loads(line)
            except ValueError:
                msg = None
            if isinstance(msg, dict) and "id" in msg:
                answer = json.dumps(_error(msg["id"], -32000, "iDevBench is not running. Open it, then try again."))
        if answer and answer.strip():
            sys.stdout.write(answer.strip() + "\n")
            sys.stdout.flush()
