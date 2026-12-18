"""The MCP endpoint for AI agents (/mcp, tools from ui/mcp-tools.json), driving the simulator (same cases as the standalone)."""

import json

import pytest
from fastapi.testclient import TestClient


@pytest.fixture()
def rpc(tmp_path, monkeypatch):
    monkeypatch.setenv("SPOOFER_DATA_DIR", str(tmp_path))
    from spoofer import server
    from spoofer.store import Store

    server.app.state.s = server.AppState()
    server.app.state.s.store = Store(tmp_path / "data.json")
    with TestClient(server.app, base_url="http://127.0.0.1:8765") as c:
        def send(method, params=None):
            r = c.post("/mcp", json={"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}})
            return r.json()

        send.client = c
        yield send


def call(rpc, tool, **args):
    return rpc("tools/call", {"name": tool, "arguments": args})["result"]


def test_handshake_and_tool_list(rpc):
    from spoofer import mcp

    init = rpc("initialize", {"protocolVersion": "2025-03-26"})["result"]
    assert (init["protocolVersion"], init["serverInfo"]["name"]) == ("2025-03-26", "idevbench")
    assert rpc("initialize", {"protocolVersion": "1999-01-01"})["result"]["protocolVersion"] == mcp.VERSIONS[0]
    tools = {t["name"]: t for t in rpc("tools/list")["result"]["tools"]}
    tap = tools["screen_tap"]
    assert len(tools) >= 30 and "call" not in tap and "aliases" not in tap and tap["inputSchema"]["required"] == ["x", "y"]
    assert all(n.replace("_", "").isalnum() and n.isascii() for n in tools)
    note = rpc.client.post("/mcp", json={"jsonrpc": "2.0", "method": "notifications/initialized"})
    assert note.status_code == 202
    assert rpc("nope")["error"]["code"] == -32601
    assert rpc.client.post("/mcp", json={"jsonrpc": "2.0", "id": 1}, headers={"origin": "https://evil.example"}).status_code == 403


def test_drives_location_and_mirroring(rpc):
    from spoofer import server

    assert call(rpc, "screen_tap", x=0.5, y=0.5)["isError"]  # not mirroring yet
    for tool, args in [("device_connect", {"driver": "mock"}), ("location_set", {"lat": 48.8584, "lon": 2.2945}),
                       ("screen_start", {"driver": "mock"}), ("screen_tap", {"x": 0.5, "y": 0.9}), ("screen_gesture", {"name": "app_switcher"}),
                       ("screen_key", {"usage": 4, "command": True}), ("device_performance", {}), ("wait", {"ms": 1}),
                       # the names from before the tools were grouped still work
                       ("tap", {"x": 0.4, "y": 0.4}), ("set_location", {"lat": 48.8585, "lon": 2.2945})]:
        r = call(rpc, tool, **args)
        assert not r.get("isError"), (tool, r)
    assert ("gesture", "app_switcher") in server.app.state.s.screen.sim_inputs
    route = call(rpc, "location_drive_route", waypoints=[{"lat": 51.5, "lon": -0.12}, {"lat": 51.501, "lon": -0.12}], legs=[{"mode": "straight"}])
    out = json.loads(route["content"][0]["text"])
    assert isinstance(out["id"], str) and isinstance(out["summary"], dict), route
    assert route["structuredContent"] == out
    assert server.app.state.s.player.status()["state"] == "playing"
    assert "settings" not in call(rpc, "location_favourites")["content"][0]["text"]
    assert call(rpc, "screen_screenshot")["isError"]  # the simulator has no screen
    bad = call(rpc, "screen_tap", x=2, y=0)
    assert bad["isError"] and "0 to 1" in bad["content"][0]["text"]
    assert rpc("tools/call", {"name": "nope", "arguments": {}})["error"]["code"] == -32602


def test_toolsets_choose_what_agents_see(rpc):
    from spoofer import server

    def names(query=None):
        url = "/mcp" + (f"?toolsets={query}" if query is not None else "")
        r = rpc.client.post(url, json={"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).json()
        return {t["name"] for t in r["result"]["tools"]}

    location = names("location")
    assert {"location_set", "guide", "wait"} <= location and not any(n.startswith("screen_") for n in location)
    server.app.state.s.store.save({"settings": {"mcp_toolsets": ["screen"]}})
    screen = names()
    assert "screen_tap" in screen and "location_set" not in screen


def test_standalone_only_tools_are_left_out(rpc, monkeypatch):
    from spoofer import mcp

    s = mcp.spec(mcp._static)
    only = {"name": "apps_test_only", "toolset": "core", "editions": ["standalone"], "description": "x",
            "inputSchema": {"type": "object", "properties": {}}, "call": [["GET", "/api/status"]]}
    monkeypatch.setitem(s, "tools", [*s["tools"], only])
    assert "apps_test_only" not in {t["name"] for t in rpc("tools/list")["result"]["tools"]}
    r = call(rpc, "apps_test_only")
    assert r["isError"] and "standalone" in r["content"][0]["text"]


def test_apps_and_clipboard_are_standalone_only(rpc):
    listed = {t["name"] for t in rpc("tools/list")["result"]["tools"]}
    assert not listed & {"apps_list", "apps_launch", "apps_terminate", "device_clipboard_read", "device_clipboard_write", "device_doctor", "ui_tree", "ui_tap", "ui_type", "ui_scroll", "ui_find", "ui_wait_for", "agent_activity"}
    assert call(rpc, "apps_list")["isError"]
    c = rpc.client
    for method, path in [("get", "/api/doctor"), ("get", "/api/ui/tree"), ("post", "/api/ui/tap"), ("get", "/api/apps"), ("post", "/api/apps/launch"), ("post", "/api/apps/terminate"), ("get", "/api/clipboard"), ("post", "/api/clipboard"),
                         ("get", "/api/agent"), ("post", "/api/agent/pause"), ("post", "/api/ui/capture")]:
        r = getattr(c, method)(path)
        assert r.status_code == 501 and "standalone" in r.json()["detail"], path
    sets = {t["id"] for t in c.get("/api/mcp/setup").json()["toolsets"]}
    assert "apps" not in sets and "ui" not in sets
    status = c.get("/api/status").json()
    assert status["features"]["agent_activity"] is False and status["agent"] == {"paused": False}


def test_tool_file_is_consistent():
    from pathlib import Path

    spec = json.loads((Path(__file__).resolve().parents[2] / "ui" / "mcp-tools.json").read_text(encoding="utf-8"))
    seen = set()
    for t in spec["tools"]:
        assert t["toolset"] in spec["toolsets"], t["name"]
        for n in [t["name"], *t.get("aliases", [])]:
            assert n not in seen, n
            seen.add(n)
        assert set(t.get("editions", ["browser", "standalone"])) <= {"browser", "standalone"}
        assert t.get("caption"), f"{t['name']} has no caption for the activity log"


def test_adds_itself_to_claude_desktop_keeping_other_settings(rpc, tmp_path, monkeypatch):
    cfg_dir = tmp_path / "Claude"
    cfg_dir.mkdir()
    (cfg_dir / "claude_desktop_config.json").write_text('{"theme": "dark", "mcpServers": {"other": {"command": "x"}}}')
    monkeypatch.setenv("SPOOFER_CLAUDE_DESKTOP_DIR", str(cfg_dir))
    c = rpc.client
    setup = c.get("/api/mcp/setup", headers={"host": "127.0.0.1:9123"}).json()
    assert setup["url"] == "http://127.0.0.1:9123/mcp" and setup["args"][-3:] == ["--mcp", "--port", "9123"]
    sets = {t["id"] for t in setup["toolsets"]}
    assert {"location", "screen"} <= sets and "core" not in sets
    assert c.post("/api/mcp/claude-desktop", headers={"host": "127.0.0.1:9123"}).status_code == 200
    cfg = json.loads((cfg_dir / "claude_desktop_config.json").read_text())
    assert cfg["theme"] == "dark" and cfg["mcpServers"]["other"] == {"command": "x"}
    assert "--mcp" in cfg["mcpServers"]["idevbench"]["args"]
    assert "passcode" in call(rpc, "guide")["content"][0]["text"]


def test_plugin_skill_matches_the_guide():
    from pathlib import Path

    root = Path(__file__).resolve().parents[2]
    guide = (root / "ui" / "mcp-guide.md").read_text(encoding="utf-8")
    skill = (root / "plugins" / "idevbench" / "skills" / "idevbench" / "SKILL.md").read_text(encoding="utf-8")
    assert skill.split("---\n", 2)[2].strip() == guide.strip()
    mcp_cfg = json.loads((root / "plugins" / "idevbench" / ".mcp.json").read_text())
    assert mcp_cfg["mcpServers"]["idevbench"] == {"type": "http", "url": "http://127.0.0.1:8766/mcp"}


# The plugin's files at each version. Claude Code and Codex keep a plugin until its version
# changes, so a skill or setting changed under the same version never reaches people who have it.
PLUGIN_VERSIONS = {
    "1.1.0": "5e8571fba7eea6d1fd41a61446f1543959c87b6140e7239c448d754eea144f5b",
    "1.2.0": "b06f9ef43627f41df2d4ac7448bdafaec0b4efcd8f75c5292e7d1b075f3aa853",
    "1.3.0": "c465add25781542386ba8dc267869f1b1760dcd7ccf813e1bf5681cf5a40c960",
}


def test_plugin_changes_come_with_a_new_version():
    import hashlib
    from pathlib import Path

    plugin = Path(__file__).resolve().parents[2] / "plugins" / "idevbench"
    manifests = {".claude-plugin/plugin.json", ".codex-plugin/plugin.json"}
    versions = {json.loads((plugin / m).read_text(encoding="utf-8"))["version"] for m in manifests}
    assert len(versions) == 1, f"the Claude and Codex manifests carry different versions: {sorted(versions)}"
    version = versions.pop()
    h = hashlib.sha256()
    for f in sorted(p for p in plugin.rglob("*") if p.is_file()):
        rel = f.relative_to(plugin).as_posix()
        if rel in manifests:
            continue
        data = f.read_bytes()
        if f.suffix in {".md", ".json"}:
            data = data.replace(b"\r\n", b"\n")
        h.update(rel.encode() + b"\0" + data + b"\0")
    assert PLUGIN_VERSIONS.get(version) == h.hexdigest(), (
        f"The plugin's files changed. Raise the version in both plugins/idevbench/.claude-plugin/plugin.json and "
        f".codex-plugin/plugin.json (it is {version}), then add it to PLUGIN_VERSIONS with \"{h.hexdigest()}\"."
    )
    assert len(set(PLUGIN_VERSIONS.values())) == len(PLUGIN_VERSIONS), "each version has its own files"
