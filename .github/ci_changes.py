"""Classify the tree GitHub checked out."""
import json
import os
from pathlib import Path
import subprocess
import sys

DOCS = {"LICENSE", "AGENTS.md", "README.md", "CHANGELOG.md", "CONTRIBUTING.md", "SECURITY.md", "THIRD_PARTY.md",
        "CODE_OF_CONDUCT.md", ".gitignore"}
DOC_DIRS = ("docs/", "reviews/", "artifacts/")
UI_DIRS = ("src/ui/", "assets/fonts/", "assets/icon/")
# The Windows build and library tests consume the ICO. Linux packaging tests use the PNG and notices.
CORE_ASSETS = {"assets/icon/meetings.ico", "assets/icon/png/256.png", "assets/fonts/Inter-LICENSE.txt"}
RUST_ROOT_FILES = {"Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "build.rs", "build.ps1", "default-runners.json"}
RUST_DIRS = (".cargo/", "src/", "crates/", "examples/", "tests/", "assets/", "packaging/")
LINUX_UI_SHARDS = ("dev-asr", "baseline")
LINUX_FULL_SHARDS = ("stable-asr", *LINUX_UI_SHARDS)
WINDOWS_ALL_PARTS = (
    "library-asr", "ui-asr", "admission-stress", "baseline-pipeline",
    "checks", "integration", "ui-kit",
)
WINDOWS_FULL_ENTRIES = tuple({"name": part, "parts": [part]} for part in WINDOWS_ALL_PARTS)
WINDOWS_CORE_PR_ENTRIES = (
    {"name": "checks-ui", "parts": ["checks", "ui-asr", "ui-kit"]},
    {"name": "core-integration", "parts": ["library-asr", "admission-stress", "baseline-pipeline", "integration"]},
)
WINDOWS_UI_ENTRIES = (
    {"name": "checks-ui", "parts": ["checks", "ui-asr", "ui-kit"]},
)
WINDOWS_TOOLS_ENTRIES = (
    {"name": "ui-kit", "parts": ["ui-kit"]},
)
# Every relay/, tools/ and scripts/ path that Rust builds or Rust tests read
# (include_str!/include_bytes!/runtime CARGO_MANIFEST_DIR joins), plus the tools/
# scripts that CI linux/windows Rust steps run as part of the Rust job:
# - scripts/meeting-pipeline/*: include_str! in src/updates_windows.rs,
#   src/core/engine_settings.rs and src/core/meeting_job.rs.
# - tools/ui-fixtures/**: include_str! (hex.json) and runtime joins
#   (annotation-note.json, notebook-note.json, notes-input-refusal/, screens/).
# - tools/frame-contracts/saved-meeting.json: include_str! in
#   src/ui/review_scenes/meeting.rs.
# - tools/ci_test_inventory.py: linux/windows/windows-integration shards and
#   the gate verify steps run Rust through it.
# - tools/prove_linux_boundaries.py: the linux boundary-check step.
# - tools/pipeline-tests.py, tools/pipeline-install-dryrun.py: the windows
#   baseline-pipeline shard steps.
# - relay/**: tests/relay_preview.rs runs the real worker through relay's
#   wrangler in windows-integration, so a relay change can break the Rust client.
RUST_KEPT_PREFIXES = ("relay/", "scripts/meeting-pipeline/", "tools/ui-fixtures/", "tools/frame-contracts/")
RUST_KEPT_FILES = frozenset({
    "tools/ci_test_inventory.py",
    "tools/prove_linux_boundaries.py",
    "tools/pipeline-tests.py",
    "tools/pipeline-install-dryrun.py",
})
ASR_PREFIXES = ("crates/sidenote-asr/", "crates/sidenote-recorder/", "crates/sidenote-speakers/", ".cargo/")
TOOLS_ONLY_WORKFLOW_FILES = {".github/workflows/render.yml"}
TOOLS_ONLY_WORKFLOW_DIRS = (".github/actions/pinned-ffmpeg/",)


def tools_only_workflow(path):
    return path in TOOLS_ONLY_WORKFLOW_FILES or path.startswith(TOOLS_ONLY_WORKFLOW_DIRS)

def git(*args):
    return subprocess.check_output(["git", *args])

def force_full_matrix(event_name, event):
    try:
        return event_name != "pull_request" or event["pull_request"]["base"]["ref"] != "main"
    except (KeyError, TypeError):
        return True

def classify(paths, event_name, event):
    docs = {p for p in paths if p in DOCS or p.startswith(DOC_DIRS)}
    relay = {p for p in paths if p.startswith("relay/")}
    tools = {p for p in paths if p.startswith(("tools/", "scripts/")) or p == "tests/linux_package.py"
             or tools_only_workflow(p)}
    workflow = any(p.startswith(".github/") and not tools_only_workflow(p) for p in paths)
    embedded = {p for p in tools if p.startswith(("scripts/meeting-pipeline/", "tools/ui-fixtures/"))}
    rust = {p for p in paths - tools if p in RUST_ROOT_FILES or p.startswith(RUST_DIRS)} | embedded
    # The surviving main push's diff can omit changes from a replaced pending run.
    main_push = event_name == "push" and event.get("ref") == "refs/heads/main"
    kept = {p for p in paths if p in RUST_KEPT_FILES or p.startswith(RUST_KEPT_PREFIXES)}
    run_all = main_push or event_name == "merge_group" or workflow or bool(paths - (docs | relay | tools | rust))
    # Only known UI paths may use the reduced matrix. Other assets may be core inputs.
    force_full = force_full_matrix(event_name, event)
    run_rust = force_full or run_all or bool(rust | kept)
    full_rust = run_rust and (force_full or any(p in CORE_ASSETS or not p.startswith(UI_DIRS) for p in paths - docs))
    asr = force_full or run_all or any(p.startswith(ASR_PREFIXES) for p in paths)
    run_tools = run_all or bool(tools) or "rust-toolchain.toml" in paths
    if force_full:
        windows_entries = WINDOWS_FULL_ENTRIES
    elif full_rust:
        windows_entries = WINDOWS_CORE_PR_ENTRIES
    elif run_rust:
        windows_entries = WINDOWS_UI_ENTRIES
    elif run_tools:
        windows_entries = WINDOWS_TOOLS_ENTRIES
    else:
        windows_entries = ()
    return {"docs_only": paths == docs, "rust": bool(rust), "workflow": workflow,
            "linux": run_rust, "windows": bool(windows_entries),
            "full_rust": full_rust, "asr": asr,
            "linux_shards": json.dumps(LINUX_FULL_SHARDS if full_rust else LINUX_UI_SHARDS) if run_rust else "[]",
            "windows_shards": json.dumps(windows_entries),
            "relay": run_all or bool(relay), "tools": run_tools}

def changed_jobs():
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text(encoding="utf-8"))
    event_name = os.environ["GITHUB_EVENT_NAME"]
    push = event_name == "push"
    if event_name == "merge_group":
        before = event["merge_group"]["base_sha"]
    else:
        before = event["before"] if push else git("rev-parse", "HEAD^1").decode().strip()
    if push and (not before.strip("0") or subprocess.run(
        ["git", "cat-file", "-e", before + "^{commit}"], capture_output=True
    ).returncode):
        changed = git("ls-tree", "-r", "--name-only", "-z", "HEAD")
    else:
        changed = git("diff", "--no-renames", "--name-only", "-z", before, "HEAD")

    outputs = classify(set(os.fsdecode(changed).split("\0")) - {""}, event_name, event)
    print(json.dumps(outputs))
    with Path(os.environ["GITHUB_OUTPUT"]).open("a", encoding="utf-8") as output:
        for key, value in outputs.items():
            print(f"{key}={str(value).lower() if isinstance(value, bool) else value}", file=output)


def self_test():
    def check_shards(result, linux, windows, full):
        assert result["full_rust"] == full, result
        assert result["linux"] == bool(linux) and result["windows"] == bool(windows), result
        assert json.loads(result["linux_shards"]) == linux, result
        assert json.loads(result["windows_shards"]) == windows, result

    full_windows = [dict(entry) for entry in WINDOWS_FULL_ENTRIES]
    core_windows = [dict(entry) for entry in WINDOWS_CORE_PR_ENTRIES]
    ui_windows = [dict(entry) for entry in WINDOWS_UI_ENTRIES]
    tools_windows = [dict(entry) for entry in WINDOWS_TOOLS_ENTRIES]

    def check_full(result):
        check_shards(result, ["stable-asr", "dev-asr", "baseline"], core_windows, True)

    def check_forced_full(result):
        check_shards(result, ["stable-asr", "dev-asr", "baseline"], full_windows, True)

    docs = {"docs/design.md", "CODE_OF_CONDUCT.md", "CONTRIBUTING.md"}
    main_pr = {"pull_request": {"base": {"ref": "main"}}}
    main_push = {"ref": "refs/heads/main"}
    group = classify(docs, "merge_group", {})
    check_forced_full(group)
    assert group["tools"] and group["relay"] and group["asr"], group
    for paths in [docs, *({path} for path in docs)]:
        result = classify(paths, "pull_request", main_pr)
        assert result["docs_only"], result
        assert not (result["relay"] or result["tools"] or result["asr"]), result
        check_shards(result, [], [], False)
    ui_paths = {"src/ui/ask.rs", "assets/icon/free-18.svg", "docs/design.md"}
    ui = classify(ui_paths, "pull_request", main_pr)
    check_shards(ui, ["dev-asr", "baseline"], ui_windows, False)
    assert not (ui["relay"] or ui["tools"] or ui["asr"]), ui
    def check_skips_rust(result, relay_flag, tools_flag):
        expected_windows = tools_windows if tools_flag else []
        check_shards(result, [], expected_windows, False)
        assert result["relay"] == relay_flag, result
        assert result["tools"] == tools_flag, result

    relay = classify({"relay/index.ts"}, "pull_request", main_pr)
    check_full(relay)
    assert relay["relay"] and not relay["tools"]
    norust_tool = classify({"tools/check.py"}, "pull_request", main_pr)
    check_skips_rust(norust_tool, False, True)
    tools = classify({"tools/pipeline-tests.py"}, "pull_request", main_pr)
    check_full(tools)
    assert tools["tools"] and not tools["relay"]
    for path in ("tools/ci_test_inventory.py", "tools/prove_linux_boundaries.py",
                 "tools/pipeline-install-dryrun.py", "tools/frame-contracts/saved-meeting.json",
                 "scripts/meeting-pipeline/hex-pipeline-run.py"):
        kept_result = classify({path}, "pull_request", main_pr)
        check_full(kept_result)
        assert kept_result["tools"] and not kept_result["relay"], kept_result
    embedded = classify({"tools/ui-fixtures/hex.json"}, "pull_request", main_pr)
    check_full(embedded)
    assert embedded["tools"]
    for paths in (docs, ui_paths, set()):
        # Even a docs-only or empty diff can follow a dropped relay/tools push.
        result = classify(paths, "push", main_push)
        check_forced_full(result)
        assert result["relay"] and result["tools"] and result["asr"], result
    for event in ({}, {"pull_request": {"base": {}}}, {"pull_request": {"base": None}},
                  {"pull_request": {"base": {"ref": "release"}}}):
        result = classify(ui_paths, "pull_request", event)
        check_forced_full(result)
        assert result["asr"] and not (result["relay"] or result["tools"]), result
    for path in ("src/core/speech_host.rs", "src/lib.rs", "assets/hex-dependency.json",
                 "assets/icon/meetings.ico", "assets/icon/png/256.png", "assets/fonts/Inter-LICENSE.txt",
                 "assets/licenses/lucide-LICENSE.txt",
                 "Cargo.toml", "Cargo.lock", "build.rs"):
        result = classify(ui_paths | {path}, "pull_request", main_pr)
        check_full(result)
        assert not (result["relay"] or result["tools"] or result["asr"]), result
    for path in (".github/workflows/ci.yml", ".github/CODEOWNERS",
                 ".github/ISSUE_TEMPLATE/bug_report.yml", ".github/pull_request_template.md",
                 "ci-support/check.py"):
        result = classify({path}, "pull_request", main_pr)
        check_full(result)
        assert result["relay"] and result["tools"] and result["asr"], result

    ui_only = classify({"src/ui/x.rs"}, "pull_request", main_pr)
    check_shards(ui_only, ["dev-asr", "baseline"], ui_windows, False)
    assert not ui_only["asr"], ui_only
    core = classify({"src/core/speech_host.rs"}, "pull_request", main_pr)
    check_full(core)
    assert not core["asr"], core
    for path in ("Cargo.toml", "Cargo.lock"):
        root_manifest = classify({path}, "pull_request", main_pr)
        check_full(root_manifest)
        assert not root_manifest["asr"], root_manifest
    toolchain = classify({"rust-toolchain.toml"}, "pull_request", main_pr)
    check_full(toolchain)
    assert toolchain["tools"] and not (toolchain["relay"] or toolchain["asr"]), toolchain
    for path in ("crates/sidenote-asr/src/main.rs", "crates/sidenote-recorder/src/main.rs",
                 "crates/sidenote-speakers/src/diarize.rs", ".cargo/config.toml"):
        result = classify({path}, "pull_request", main_pr)
        check_full(result)
        assert result["asr"], result

    gitignore = classify({".gitignore"}, "pull_request", main_pr)
    assert gitignore["docs_only"], gitignore
    check_shards(gitignore, [], [], False)
    assert not (gitignore["relay"] or gitignore["tools"] or gitignore["asr"]), gitignore
    ui_gitignore = classify({"src/ui/x.rs", ".gitignore"}, "pull_request", main_pr)
    check_shards(ui_gitignore, ["dev-asr", "baseline"], ui_windows, False)
    assert not (ui_gitignore["relay"] or ui_gitignore["tools"] or ui_gitignore["asr"]), ui_gitignore

    for path in (".github/workflows/render.yml", ".github/actions/pinned-ffmpeg/action.yml"):
        result = classify({path}, "pull_request", main_pr)
        check_shards(result, [], tools_windows, False)
        assert result["tools"] and not (result["relay"] or result["workflow"] or result["asr"]), result
    for render_path in (".github/workflows/render.yml", ".github/actions/pinned-ffmpeg/action.yml"):
        result = classify({render_path, ".github/workflows/ci.yml"}, "pull_request", main_pr)
        check_full(result)
        assert result["relay"] and result["tools"] and result["asr"], result
    print("CI classifier self-test passed")

if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
    else:
        changed_jobs()
