"""Classify the tree GitHub checked out."""
import json
import os
from pathlib import Path
import subprocess
import sys

DOCS = {"LICENSE", "AGENTS.md", "README.md", "CHANGELOG.md", "CONTRIBUTING.md", "SECURITY.md", "THIRD_PARTY.md",
        "CODE_OF_CONDUCT.md"}
DOC_DIRS = ("docs/", "reviews/", "artifacts/")
UI_DIRS = ("src/ui/", "assets/fonts/", "assets/icon/")
# The Windows build and library tests consume the ICO. Linux packaging tests use the PNG and notices.
CORE_ASSETS = {"assets/icon/meetings.ico", "assets/icon/png/256.png", "assets/fonts/Inter-LICENSE.txt"}
RUST_ROOT_FILES = {"Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "build.rs", "build.ps1", "default-runners.json"}
RUST_DIRS = (".cargo/", "src/", "crates/", "examples/", "tests/", "assets/", "packaging/")
LINUX_UI_SHARDS = ("dev-asr", "baseline")
WINDOWS_UI_SHARDS = ("ui-asr",)
LINUX_FULL_SHARDS = ("stable-asr", *LINUX_UI_SHARDS)
WINDOWS_FULL_SHARDS = ("library-asr", *WINDOWS_UI_SHARDS, "admission-stress", "baseline-pipeline")

def git(*args):
    return subprocess.check_output(["git", *args])

def force_full_matrix(event_name, event):
    try:
        return event_name != "pull_request" or event["pull_request"]["base"]["ref"] != "main"
    except (KeyError, TypeError):
        return True

def classify(paths, force_full):
    docs = {p for p in paths if p in DOCS or p.startswith(DOC_DIRS)}
    relay = {p for p in paths if p.startswith("relay/")}
    tools = {p for p in paths if p.startswith(("tools/", "scripts/")) or p == "tests/linux_package.py"}
    workflow = any(p.startswith(".github/") for p in paths)
    embedded = {p for p in tools if p.startswith(("scripts/meeting-pipeline/", "tools/ui-fixtures/"))}
    rust = {p for p in paths - tools if p in RUST_ROOT_FILES or p.startswith(RUST_DIRS)} | embedded
    run_all = workflow or bool(paths - (docs | relay | tools | rust))
    # Only known UI paths may use the reduced matrix. Other assets may be core inputs.
    full_rust = force_full or any(p in CORE_ASSETS or not p.startswith(UI_DIRS) for p in paths - docs)
    run_rust = force_full or bool(paths - docs)
    return {"docs_only": paths == docs, "rust": bool(rust), "workflow": workflow,
            "linux": run_rust, "windows": run_rust,
            "full_rust": full_rust,
            "linux_shards": json.dumps(LINUX_FULL_SHARDS if full_rust else LINUX_UI_SHARDS) if run_rust else "[]",
            "windows_shards": json.dumps(WINDOWS_FULL_SHARDS if full_rust else WINDOWS_UI_SHARDS) if run_rust else "[]",
            "relay": run_all or bool(relay), "tools": run_all or bool(tools)}

def changed_jobs():
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text(encoding="utf-8"))
    event_name = os.environ["GITHUB_EVENT_NAME"]
    push = event_name == "push"
    before = event["before"] if push else git("rev-parse", "HEAD^1").decode().strip()
    if push and (not before.strip("0") or subprocess.run(
        ["git", "cat-file", "-e", before + "^{commit}"], capture_output=True
    ).returncode):
        changed = git("ls-tree", "-r", "--name-only", "-z", "HEAD")
    else:
        changed = git("diff", "--no-renames", "--name-only", "-z", before, "HEAD")

    outputs = classify(set(os.fsdecode(changed).split("\0")) - {""}, force_full_matrix(event_name, event))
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

    def check_full(result):
        check_shards(result, ["stable-asr", "dev-asr", "baseline"],
                     ["library-asr", "ui-asr", "admission-stress", "baseline-pipeline"], True)

    docs = {"docs/design.md", "CODE_OF_CONDUCT.md", "CONTRIBUTING.md"}
    for paths in [docs, *({path} for path in docs)]:
        result = classify(paths, False)
        assert result["docs_only"], result
        assert not (result["relay"] or result["tools"]), result
        check_shards(result, [], [], False)
    ui_paths = {"src/ui/ask.rs", "assets/icon/free-18.svg", "docs/design.md"}
    main_pr = {"pull_request": {"base": {"ref": "main"}}}
    ui = classify(ui_paths, force_full_matrix("pull_request", main_pr))
    check_shards(ui, ["dev-asr", "baseline"], ["ui-asr"], False)
    assert not (ui["relay"] or ui["tools"]), ui
    relay = classify({"relay/index.ts"}, False)
    check_full(relay)
    assert relay["relay"] and not relay["tools"]
    tools = classify({"tools/pipeline-tests.py"}, False)
    check_full(tools)
    assert tools["tools"] and not tools["relay"]
    embedded = classify({"tools/ui-fixtures/hex.json"}, False)
    check_full(embedded)
    assert embedded["tools"]
    for paths in (docs, ui_paths, set()):
        check_full(classify(paths, force_full_matrix("push", {"ref": "refs/heads/main"})))
    for event in ({}, {"pull_request": {"base": {}}}, {"pull_request": {"base": None}},
                  {"pull_request": {"base": {"ref": "release"}}}):
        check_full(classify(ui_paths, force_full_matrix("pull_request", event)))
    for path in ("src/core/speech_host.rs", "src/lib.rs", "assets/hex-dependency.json",
                 "assets/icon/meetings.ico", "assets/icon/png/256.png", "assets/fonts/Inter-LICENSE.txt",
                 "assets/licenses/lucide-LICENSE.txt",
                 "Cargo.toml", "Cargo.lock", "build.rs"):
        result = classify(ui_paths | {path}, False)
        check_full(result)
        assert not (result["relay"] or result["tools"]), result
    for path in (".github/workflows/ci.yml", ".github/CODEOWNERS",
                 ".github/ISSUE_TEMPLATE/bug_report.yml", ".github/pull_request_template.md",
                 "ci-support/check.py"):
        result = classify({path}, False)
        check_full(result)
        assert result["relay"] and result["tools"], result
    print("CI classifier self-test passed")

if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
    else:
        changed_jobs()
