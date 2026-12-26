"""One disposable MCP session for routine QA tests."""
import json
import os
from pathlib import Path, PurePosixPath, PureWindowsPath
import sys
import time

case, platform, mode, *args = sys.argv[1:]
assert mode == "--mcp"
path = PureWindowsPath if platform == "win32" else PurePosixPath
root = path(Path.cwd())
assert root.name == "mcp-stdio"
assert args == ["--data-dir", os.environ["SIDENOTE_DATA_DIR"],
                "--meetings-dir", os.environ["SIDENOTE_HEX_DIR"],
                "--peers-dir", os.environ["SIDENOTE_PEERS_DIR"]]
for key in ("HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "XDG_DATA_HOME",
            "SIDENOTE_DATA_DIR", "SIDENOTE_STATE_DIR", "SIDENOTE_HEX_DIR", "SIDENOTE_PEERS_DIR"):
    assert path(os.environ[key]).parent == root and Path(os.environ[key]).is_dir()
assert "SIDENOTE_EXE" not in os.environ


def receive(method):
    request = json.loads(input())
    assert request["jsonrpc"] == "2.0" and request["method"] == method
    return request


def respond(request, result):
    print(json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}), flush=True)


init = receive("initialize")
if case == "silent":
    time.sleep(60)
if case == "invalid":
    print("invalid", flush=True)
    sys.exit()
if case == "id":
    init["id"] = 99
respond(init, {"protocolVersion": "2025-11-25", "capabilities": {}, "serverInfo": {"name": "Fern", "version": "1"}})
assert "id" not in receive("notifications/initialized")
listing = receive("tools/list")
name = "list_clouds" if case == "missing" else "list_meetings"
respond(listing, {"tools": [] if case == "empty" else [{"name": name}]})
if case in ("empty", "missing"):
    sys.exit()
call = receive("tools/call")
assert call["params"] == {"name": "list_meetings", "arguments": {}}
respond(call, {"isError": case == "error", "content": [{"type": "text", "text": "OK"}],
               "structuredContent": {"data": {"items": []}}})
assert sys.stdin.read() == ""
if case == "hang":
    time.sleep(60)
