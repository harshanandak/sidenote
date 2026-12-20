"""Verify every dev.9 setting key against the rendered Settings element trees."""
import argparse
import json
from pathlib import Path


HIDDEN_PAGES = ("Connected apps", "Sync")
HIDDEN_CONTROLS = {"mcp-connect", "feature-Other devices", "sync-folder", "relay-preview", "relay-address"}


def nodes(value):
    if isinstance(value, dict):
        yield value
        for child in value.values():
            yield from nodes(child)
    elif isinstance(value, list):
        for child in value:
            yield from nodes(child)


def entered_query(tree, input_key, query):
    return any(node.get("path", "").endswith(f"/{input_key}/value/input") and node.get("text") == query
               for node in nodes(tree))


RETIRED_KEYS = {
    "dictation.shortcut", "dictation.language", "dictation.max_seconds", "dictation.paste_method",
    "dictation.remove_filler_words", "shortcuts.paste_last", "shortcuts.toggle_meeting",
    "cloud.api_key", "network.proxy", "hex.model",
}
RECORDING_SCENES = (
    "hex-dictation", "hex-setup", "hex-installing", "hex-install-failed", "hex-installed",
    "hex-start-failed", "hex-meetings-off", "hex-meetings-enable",
)
REMOVED_CONTROLS = {
    "settings-page-Hex and dictation", "recorder-choice-row", "recorder-options", "recorder-hex",
    "recorder-native", "hex-setup", "hex-install", "hex-install-progress", "hex-setup-retry",
    "hex-setup-open", "hex-download-page", "hex-install-recheck", "hex-meetings-setup",
    "hex-meetings-instructions", "hex-meetings-recheck", "hex-meetings-enable",
}


def verify_recording(path, width, height):
    elements = json.loads(path.read_text(encoding="utf-8-sig"))["elements"]
    controls = {n["key"]: n for n in elements if n.get("key")}
    assert controls["settings-title"]["text"] == "Recording", path
    assert REMOVED_CONTROLS.isdisjoint(controls), (path, REMOVED_CONTROLS.intersection(controls))
    for key in ("recorder-microphone-row", "recorder-system-audio-row", "recorder-no-speech-row",
                "recorder-gguf-row", "from-hex-card", "from-hex-meetings"):
        assert key in controls, (path, key)
    assert controls["recorder-native-note"]["text"].strip(), path
    for key in ("recorder-system-audio-toggle", "recorder-no-speech-toggle", "recorder-gguf-download"):
        control = controls[key]
        assert control["focusable"], (path, key)
        x, y, w, h = control["rect"]
        assert 0 <= x < x + w <= width and 0 <= y < y + h <= height, (path, key)
    for node in elements:
        text = (node.get("text") or "").lower()
        if "hex" in text:
            assert "install" not in text and "repair" not in text, (path, text)


def verify_legacy_controls(mapping, baseline, keys, all_keys, stable):
    assert len(mapping) == len(baseline) == 49
    assert {item["key"] for item in mapping} == set(baseline)
    assert {item["key"] for item in mapping if item["home"] is None} == RETIRED_KEYS
    for item in mapping:
        key = item["key"]
        assert key in item["search_aliases"], key
        assert item["preserve_controls"] == baseline[key], key
        controls = set(baseline[key])
        if key in RETIRED_KEYS or (stable and key == "features.other_devices"):
            controls.add(item["target"])
            controls.update({f"find-setting-{control}" for control in controls})
            assert all_keys.isdisjoint(controls), (key, all_keys & controls)
        else:
            assert controls <= keys, (key, controls - keys)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", nargs="?", type=Path, default=Path("artifacts/settings"))
    parser.add_argument("--channel", choices=("stable", "dev"), default="dev")
    args = parser.parse_args()
    folder = args.folder
    stable = args.channel == "stable"
    manifest = json.loads((Path(__file__).parent / "ui-fixtures/settings-legacy-keys.json").read_text())
    trees = list(folder.glob("settings-*-1280-light.json"))
    assert trees, f"No render trees in {folder}"
    keys, all_keys = set(), set()
    for tree in folder.glob("settings-*.json"):
        data = json.loads(tree.read_text(encoding="utf-8-sig"))
        assert not data["warnings"], f"Render warnings in {tree}"
        rendered = {n["key"] for n in nodes(data) if isinstance(n.get("key"), str)}
        all_keys.update(rendered)
        if tree in trees:
            keys.update(rendered)
    if stable:
        hidden = HIDDEN_CONTROLS | {f"find-setting-{key}" for key in HIDDEN_CONTROLS}
        hidden |= {f"settings-page-{page}" for page in HIDDEN_PAGES} | {"privacy-connected-apps"}
        assert all_keys.isdisjoint(hidden), f"Stable Settings exposes {sorted(all_keys & hidden)}"
    mapping = json.loads((Path(__file__).parent / "ui-fixtures/settings-search-map.json").read_text(encoding="utf-8"))
    verify_legacy_controls(mapping, manifest["keys"], keys, all_keys, stable)
    assert all_keys.isdisjoint(REMOVED_CONTROLS), all_keys & REMOVED_CONTROLS
    for name in ("General", "Meetings", "Prompt library", "Tasks", "Recording", "Models and agents", "Connected apps", "Appearance and startup", "Sync", "Privacy and data", "Updates", "Diagnostics"):
        assert (f"settings-page-{name}" in keys) == (not stable or name not in HIDDEN_PAGES), name
    assert "settings-page-People" not in keys, "People belongs to the home sidebar, not Settings"
    search = json.loads((folder / "settings-search-1280-light.json").read_text(encoding="utf-8-sig"))
    search_nodes = list(nodes(search))
    assert any(node.get("key") == "hs-meetings.silence_threshold" and node.get("rect", [0,-1,0,0])[1] >= 108 and node.get("rect", [0,0,0,0])[1] + node.get("rect", [0,0,0,0])[3] <= 800 and node.get("fill") == "#fff3c4ff" for node in search_nodes), "Search did not reveal the Advanced row"
    assert any(node.get("key") == "settings-advanced" and node.get("expanded") for node in search_nodes), "Search did not open Advanced"
    for theme in ("dark", "light"):
        for width in (1280, 390):
            for scene in RECORDING_SCENES:
                path = folder / f"settings-{scene}-{width}-{theme}.json"
                verify_recording(path, width, 1800 if scene == "hex-dictation" else 900)
    if not stable:
        connected = json.loads((folder / "settings-connected-apps-1280-light.json").read_text(encoding="utf-8-sig"))
        assert any(n.get("key") == "mcp-connect" for n in nodes(connected))
    privacy = json.loads((folder / "settings-privacy-data-1280-light.json").read_text(encoding="utf-8-sig"))
    assert any(n.get("key") == "privacy-connected-apps" for n in nodes(privacy)) == (not stable)
    assert not any(n.get("key") == "mcp-connect" for n in nodes(privacy))
    for query in ("MCP", "connect", "Claude", "Codex", "Cursor", "OpenCode"):
        tree = json.loads((folder / f"settings-mcp-search-{query}-1280-light.json").read_text(encoding="utf-8-sig"))
        assert entered_query(tree, "hex-filter", query), query
        assert any(n.get("key") == "find-setting-mcp-connect" for n in nodes(tree)) == (not stable), query
    if stable:
        hidden_titles = {f"Settings · {page}" for page in HIDDEN_PAGES}
        for query in HIDDEN_PAGES:
            search_tree = json.loads((folder / f"settings-hidden-search-{query}-1280-light.json").read_text(encoding="utf-8-sig"))
            assert entered_query(search_tree, "hex-filter", query), query
            finder = json.loads((folder / f"settings-hidden-finder-{query}-1280-light.json").read_text(encoding="utf-8-sig"))
            assert entered_query(finder, "finder-input", query), query
            labels = {n.get("label") for n in nodes(finder) if (n.get("key") or "").startswith("finder-row-")}
            assert labels.isdisjoint(hidden_titles), (query, labels & hidden_titles)
        print("PASS: Stable excludes Sync and Connected apps from Settings, Privacy and Ctrl+K.")
    print(f"PASS: {args.channel} legacy setting keys, sidebar and search reveal verified in {len(trees)} render trees.")
    print(f"PASS: {len(RECORDING_SCENES) * 4} Recording renders verified across both widths and themes.")


if __name__ == "__main__":
    main()
