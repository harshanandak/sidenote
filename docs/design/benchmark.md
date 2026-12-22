# UI benchmark contract

`docs/design/benchmark.html` is the locked visual reference for the desktop UI. Open it
in a browser. Light and Dark switch every frame between Olive light and Olive charcoal
dark; Fit toggles between scaled and actual size.

The page is the approved 2026-11-30 benchmark with a short list of changes. Its tokens,
type, logo, note style, segmented tabs and settings layout are kept as they were. Every frame says what is kept and what changed.

## Rules for UI lanes

- Build against the frame for your area. If the code and the benchmark disagree, the
  benchmark wins. If the benchmark says nothing, keep what ships and remove rather than add.
- Use the tokens in `src/ui/kit/tokens.rs`, the colours in `src/ui/theme.rs` and the text
  roles in `docs/design/typography.md`. No new colours or type roles.
- Icons are Solar Linear from `src/ui/icons/solar.rs` at the Regular weight (1.8). Window
  controls stay the OS caption glyphs. The status rings and the logo are drawn as before.

## What changed

| Area | Change | Sizes |
| --- | --- | --- |
| Meeting note | Your notes is hidden while empty. The side panel starts closed and opens from the title bar; Sidenote remembers the choice. It shows To close and Your tasks, one line per row and three rows at most, then Everyone else, People and Remembered as closed rows with a count; one opens at a time. Nothing shows twice: To close sits in the panel while it is open and at the top of the Summary while it is closed. While recording, the panel holds To close, From the invite and People. The note is a 560 reading column on the same centre line as the Ask bar, panel open or closed. The template name moves to the ... menu. No transcript hint line. | Panel 304, rows 32, column 560 |
| Recording and paused | The wave capsule shows only while a meeting is running. Before the start: no capsule, Start recording above the bar. Recording: the wave moves, the timer counts. Paused: a plain flat line, grey timer. The capsule wave drops the logo's hooked left end, still or moving. Generate notes sits above the bar. The meeting ends only on Generate notes or New meeting. No Recording badge. | Ask bar 640 x 48 |
| Ask bar | Same bar on every page, no backdrop: the input, the model mark and one round button. The model mark, icon only, opens one menu for the model and what to ask about. The placeholder says the context ("Ask about this meeting"). The button is a mic at rest, a moving wave while you talk and send once there is text. `@` also picks the context (meeting, project, person, workspace, team, Memory) and leaves a token in the input. `/` opens saved prompts. Hold Space anywhere outside a text field to talk; the words appear as you speak. Letting go leaves the text for Enter; a setting sends it right away. | Buttons 32, model menu 280, `@` and `/` menus 330 |
| Sidebar | Diary moves into the main group after Notes; no separate gap. Memory shows how many items need you. As in the approved Round 17, the workspace is the top row in place of the wordmark (logo, name, chevron) and opens the workspace menu; the team scope sits right under it and opens the team menu. Every page follows both. Chats ends with an All chats row; an empty list says what to do. | Sidebar 204 |
| People | A To confirm tab and a short box when Sidenote cannot tell our team from external, each with its reason. O and X answer; it asks once per person. | Pane 372 |
| Memory and Decisions | Two views. Inbox holds what is left to close; Memory holds what is kept, in Notion-style sections with where each item came from. The top Inbox item opens in place with its evidence: a timeline or a before and after, what each option changes, and a quote to play. Enter takes the suggestion, 1 and 2 pick, X rejects, J and K move, O opens the full decision page. Hold Space and speak: the wave plays in the Ask bar with the item as its scope, and letting go applies it, with Undo (Z). Review by voice (V) keeps listening and opens the next item after each answer; Esc stops. Sorted for later gives a reason for each item. Every meeting, person and project page shows a To close section, and one spoken sentence can close several items there. | Column 640, rows 40, To close rows 34 |
| Settings | Recording is a bring-your-own-model engine: voice activity, language detection, transcription, speakers; any step takes your model; transcription routes by language. Voice sets hold Space, what happens on letting go, Review by voice and the models it uses on this PC. Sync pairs by QR code or a six-digit code, Tailscale first, then Cloudflare Tunnel, OpenTunnel, same network; paired devices show their keys; `sidenote serve` sits under Advanced. Models and agents lists Claude Code, Codex, on this PC and any ACP agent, which does what, and what agents can touch. Workspaces and People panes added. | Column 700 |

The side panel and its rows (32 high), the Memory rows (40 high), the To close section (rows 34 high) and the decision pill are the only new measurements. Add them
as named tokens in the lane that first ships them.

## Voice models

Proposed, not built or measured in Sidenote. Speeds are published figures or estimates.

| Step | Model | Note |
| --- | --- | --- |
| Hearing you | Moonshine v2 Tiny or Small, English, MIT | Streams words while Space is held. Check that the pinned `transcribe.cpp` supports it. Only Tiny is estimated to fit in 100 MB. |
| Other languages | The models picked in Recording | |
| Knowing when you finished | Silero VAD v6.2 (already used) and Smart Turn v3 | Smart Turn is needed only for Review by voice. |
| Short answers | Direct matching: yes, no, skip, a date, an option name | No model. Estimated under 200 ms after letting go. |
| Longer answers | Qwen3.5 2B, Q4, limited to the open items and their options | Optional download, about 1.4 to 2.2 GB of memory, unloaded when idle. Estimated 0.8 to 1.8 s on a laptop CPU. Without it, the default agent answers. |

## The page

The page is self-contained: frame markup and the approved style sheets sit in one JSON
block, and each frame renders in its own shadow root. Figtree and Fraunces are embedded from
`assets/fonts/` so the page renders the same in any viewer.
