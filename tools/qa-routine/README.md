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
- Built `sidenote` binary (Linux `x86_64-unknown-linux-gnu` or Windows) with Rune
  tooling enabled. On the Linux QA boxes build it with:

  ```bash
  flock /home/boxes/box-check.lock cargo build --release --locked -j2 \
    --target x86_64-unknown-linux-gnu --features dev,rune/tooling --bin sidenote
  ```

  Verify tooling before running the suite with the binary this build produced:
  `target/x86_64-unknown-linux-gnu/release/sidenote --list-scenes` must print
  `settings-general` and exit. Do not substitute a `sidenote` found on `PATH`.
  Debug builds include the tooling without `rune/tooling`. A release binary built
  without it refuses `--list-scenes`, `--snap` and `--tree` with exit code 2
  (`missing_tooling_flag` in `src/desktop.rs`). Older binaries ignored those flags
  and kept running as the ordinary desktop app, so keep a timeout on this check.
- Linux full mode additionally needs `xvfb-run`, `xdotool`, and `scrot` for the
  mandatory live desktop pass.

## Run

```bash
python3 tools/qa-routine/run.py --exe /path/to/sidenote
xvfb-run -a -s "-screen 0 1920x1200x24" \
  python3 tools/qa-routine/run.py --mode full --deadline 10800 \
  --exe target/x86_64-unknown-linux-gnu/release/sidenote --gallery /path/to/qa-gallery
```

After each green CI run for a push to `main`, `.github/workflows/qa-on-build.yml` runs
`short` mode on Windows against the debug app that run built. CI keeps the app
(`qa-build-not-a-release-<sha>`) and the gallery (`qa-gallery-<sha>`) for three days.
Never use that app for speed measurements.

The default `short` mode is the CI core pass and stops at the first failed assertion.
`full` adds empty/populated startup, deeper navigation and workspace checks, every
reachable Settings page, a curated fixture-scene gallery in dark and light, a
loopback-only `serve` probe, and a live desktop pass. Full-mode capabilities run as
separate restarted application processes with their own step deadlines. A failed
capability is recorded in `coverage.failures`, its artifacts are renamed with a
`FAILED` suffix, and later capabilities still run so one product bug cannot hide the
rest of the evidence; after the gallery is published the process exits nonzero if any
capability failed. The desktop pass launches the ordinary windowed binary (not `--snap`)
with an inspect socket, resizes it to 1600×1000 inside the 1920×1200 Xvfb screen,
drives keyboard input through `xdotool`, validates palette focus and every destination
through the live accessibility/tree socket, and captures the real X11 window with
`scrot -w`. A navigation that cannot be validated is retried once, then saved as
`<area>-<state>-desktop-FAILED.png` and excluded from coverage counts.

Native desktop recording is gated on Linux: `src/updates_unix.rs` hardcodes the listener
as not ready, so the suite does not attempt real audio capture there. The meeting start,
controls, transcript, notes, stop, and ended states are covered through deterministic
`live-*`, `meeting-parts-*`, and `perf-meeting` fixture scenes and labeled `fixture`;
persistence is covered separately by restarting the real headless load path against the
same isolated data directory and labeled `headless`.

Options:

- In full mode, on Linux and Windows, `17_mcp_stdio` starts `--mcp` in a fresh, empty workspace, initializes the session, lists tools, calls `list_meetings`, and requires a clean exit on stdin EOF. A Stable build turns external MCP off, so the check reports `unavailable` there.
- `--exe PATH`: Path to the `sidenote` binary (defaults to `$SIDENOTE_EXE`, then `target/debug/sidenote`, then `PATH`).
- `--mode short|full`: CI core pass or the deep pass (default `short`).
- `--deadline SECS`: Total suite wall-clock deadline (default `120`; use up to `10800` for full).
- `--step-deadline SECS`: Per-step process deadline (default `25`).
- `--gallery DIR`: Directory receiving `<area>-<state>-<desktop|headless|fixture>.png` plus matching logs, evidence/tree JSON, `gallery-manifest.jsonl`, per-label/per-area `coverage-counts.json`, unmatched serve/process/app logs, and an `index.md` listing every image with its label and non-blank/layout/log check result (default `artifacts/qa-routine-gallery`; empty disables publishing). `desktop` means a real window captured from X11; `headless` means `--snap`/`--tree` against real isolated state; `fixture` means a synthesized `--scene` render.
- `--expect-note TEXT`: Expected substring in the saved and restarted Markdown note.
- `--miss-query TEXT`: Non-matching search query used for the negative filtering control.
- `--negative-control NAME`: Deliberately corrupt one oracle (`tab-content`, `tab-indicator`, `palette-input`, `palette-query`, or `palette-rows`) so the named assertion must fail; used only to prove the assertion is live.
- `--keep`: Keep the temporary directory on success (always kept on failure).

## Output

Prints compact single-line JSON:

- Success: `{"ok":true,"summary":"passed","steps":15,"elapsed_s":63.0,"checks":{"log_scan":"stdout_stderr_and_sidenote_log","audio_capture":false},"coverage":{},"gallery":{"png_count":0,"coverage_counts":{"desktop":{},"headless":{},"fixture":{}}},"failed":null}` (exit `0`; counts and step totals vary by mode).
- On Windows, full mode cannot run `15_serve_loopback` (the HTTP endpoint is Linux-only) or `16_desktop_live` (X11 tools). They are listed in `unavailable`, and `summary` reads `passed, 2 unavailable on Windows: ...`. Linux must run both.
- Failure: `{"ok":false,"step":"...","reason":"...","elapsed_s":...,"checks":{"log_scan":"stdout_stderr_and_sidenote_log","audio_capture":false},"artifacts":{"screenshot":"...","tree":"...","log":"...","app_log":"...","diagnostics":"..."}}` (exit `1`, or `124` on timeout). In full mode, independently captured capability failures instead appear under `coverage.failures` after all later steps have had a chance to run; artifacts for those attempts use `*_FAILED` names and are excluded from coverage counts.

## Coverage

1. Clean launch and render on the real headless load path (no `--scene`), failing on panics, uncaught errors, error log lines, and 5xx / failed local API log lines.
2. Create, type, edit, and save a real personal Markdown note attached to a synthetic meeting entry; restart and verify the persisted text on disk and in the reopened meeting view; verify the real search UI returns the matching result row distinct from the `search` input box.
3. Create and open a project, switch workspace tabs (`Meetings`, `Tasks`, `Decisions`, `Overview`) asserting each tab's own live content and tying the moving selection indicator to the requested tab, restart, and verify persistence.
4. Open Chats (asserting `chats-page` / `chats-pane`), open Tasks (asserting `tasks-pane`), create a manual task, toggle its completion state, restart, and verify persisted state.
5. Navigation, keyboard shortcuts (`Ctrl+K`, `Escape`, `Ctrl+\`), command palette (asserting `finder` is open, `finder-input` contains the typed query, live `finder-row-*` labels match that query, then the palette closes after `Escape`), layout bounds sanity, and dead-click assertions.
   Two headless restarts check Finder destinations. A tap on the Northwind transcript result for `survey numbers` must open that meeting and show Tom’s matching line in the transcript panel. Enter on the manual task query must open the saved title and **Mark not done** action in the task detail panel. Both checks require Finder to close.
6. Full mode only: fixture-labeled meeting lifecycle states (start, controls, transcript, notes, stop, and ended); headless meeting/note restart persistence; notes menus, filters, annotations and editor controls; Projects/People/Companies workspace surfaces (including the company breadcrumb returning to People → External and People header totals following the search filter); the meeting Your notes tab appearing only once a meeting has personal notes; Chats and Ask composer controls; Memory; reachable Settings pages in dark and light where defined; loopback-only `serve` readiness; and validated live desktop navigation across Home, Notes, meeting detail, Projects, Tasks, People, Companies, Memory and Settings. Native desktop recording remains gated out on Linux rather than exercised.
7. Full mode only: deterministic fixture scene gallery for compact, overflow, empty/error, and platform-specific states that cannot be reached honestly through the isolated real-state pass. Fixture images are labeled `fixture` rather than presented as desktop coverage.

### Edited summary confirmation (full mode)

These captures use the `screens-summary` **fixture** in a separate temporary
profile. Ordinary headless startup skips the desktop refresh that loads notes
jobs. This scene reads the saved job and opens Northwind on the Summary tab.
The profile contains a generated context, a saved edit and a waiting replacement
request. Each restart taps **Write again** on the banner.

With no helper selected, the banner must show the settings warning. With an
enabled helper, the suite checks the confirmation dialog, chooses **Keep my
summary** on a fresh launch, then confirms **Write again** on another launch.
The waiting job must stay unchanged until confirmation. Confirmation must queue
a replacement with a new generation, an input revision and edit consent. The
generated file and displayed edit must survive.

Admission can wake a worker. The suite holds its lock and removes the request
before releasing it. This check stops at queue admission and leaves provider
execution, publication and desktop refresh untested. The Python unit tests
inspect the files and simulate UI and queue responses. They do not launch SideNote.
