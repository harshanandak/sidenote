# Routine User-Action QA Suite

Standalone headless QA suite driving the native `sidenote` binary against a brand-new
temporary workspace (`HOME`, `XDG_*`, `APPDATA`, `LOCALAPPDATA`, `--data-dir`,
`--meetings-dir`, and `--peers-dir` all isolated).

## What this suite does and does not cover

- **Personal note on a synthetic meeting entry:** The suite writes and edits a real
  personal Markdown note (`notes.md`) attached to a synthetic meeting folder copied
  from `tools/ui-fixtures/screens/meetings/1793678400000-1`. It does **not** record
  a meeting or capture audio.
- **Log-based error detection (not network capture):** "API/error" detection scans the
  app's captured stdout/stderr log output and `data/sidenote.log` (when written) for
  panics, uncaught errors, error log lines, and HTTP 5xx / failed local API log lines.
  It does **not** perform packet or network capture.

## Requirements

- Python 3 (stdlib only)
- Built `sidenote` binary (Linux `x86_64-unknown-linux-gnu` or Windows)

## Run

```bash
python3 tools/qa-routine/run.py --exe /path/to/sidenote
```

Options:

- `--exe PATH`: Path to the `sidenote` binary (defaults to `$SIDENOTE_EXE`, then `target/debug/sidenote`, then `PATH`).
- `--deadline SECS`: Total suite wall-clock deadline (default `120`).
- `--step-deadline SECS`: Per-step process deadline (default `25`).
- `--expect-note TEXT`: Expected substring in the saved and restarted Markdown note.
- `--miss-query TEXT`: Non-matching search query used for the negative filtering control.
- `--negative-control NAME`: Deliberately corrupt one oracle (`tab-content`, `tab-indicator`, `palette-input`, `palette-query`, or `palette-rows`) so the named assertion must fail; used only to prove the assertion is live.
- `--keep`: Keep the temporary directory on success (always kept on failure).

## Output

Prints compact single-line JSON:

- Success: `{"ok":true,"steps":15,"elapsed_s":63.0,"checks":{"log_scan":"stdout_stderr_and_sidenote_log","audio_capture":false},"failed":null}` (exit `0`).
- Failure: `{"ok":false,"step":"...","reason":"...","elapsed_s":...,"checks":{"log_scan":"stdout_stderr_and_sidenote_log","audio_capture":false},"artifacts":{"screenshot":"...","tree":"...","log":"...","app_log":"...","diagnostics":"..."}}` (exit `1`, or `124` on timeout).

## Coverage

1. Clean launch and render on the real headless load path (no `--scene`), failing on panics, uncaught errors, error log lines, and 5xx / failed local API log lines.
2. Create, type, edit, and save a real personal Markdown note attached to a synthetic meeting entry; restart and verify the persisted text on disk and in the reopened meeting view; verify the real search UI returns the matching result row distinct from the `search` input box.
3. Create and open a project, switch workspace tabs (`Meetings`, `Tasks`, `Decisions`, `Overview`) asserting each tab's own live content and tying the moving selection indicator to the requested tab, restart, and verify persistence.
4. Open Chats (asserting `chats-page` / `chats-pane`), open Tasks (asserting `tasks-pane`), create a manual task, toggle its completion state, restart, and verify persisted state.
5. Navigation, keyboard shortcuts (`Ctrl+K`, `Escape`, `Ctrl+\`), command palette (asserting `finder` is open, `finder-input` contains the typed query, live `finder-row-*` labels match that query, then the palette closes after `Escape`), layout bounds sanity, and dead-click assertions.
