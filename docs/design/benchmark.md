# UI benchmark contract

`docs/design/benchmark.html` is the locked visual reference for the desktop UI. Open it
in a browser. Light and Dark switch every frame between Olive light and Olive charcoal
dark; Fit toggles between scaled and actual size.

The page is the approved 2026-11-30 benchmark with a short list of changes. Its tokens,
type, logo, sidebar, note style, segmented tabs, Ask bar and settings layout are kept as
they were. Every frame says what is kept and what changed.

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
| Meeting note | Your notes is hidden while empty. The rail moves into a closable Details panel on the page colour with one soft left border. With the panel closed, the column and Ask bar centre on the page. No transcript hint line. | Panel 304, column 640 |
| Recording and paused | Start: flat wave, no timer. Recording: the wave moves, the timer counts. Paused: flat line, grey timer, Generate notes above the bar. The meeting ends only on Generate notes or New meeting. No Recording badge. | Ask bar 640 x 48 |
| Ask bar | Same bar on every page, no backdrop. `@` picks the scope (meeting, project, person, workspace, team, Memory) and leaves a token in the input; the scope chip follows. `/` opens saved prompts. | Menu 330 wide |
| Sidebar | Diary moves into the main group after Notes; no separate gap. Memory shows how many items need you. As in the approved Round 17, the workspace is the top row in place of the wordmark (logo, name, chevron) and opens the workspace menu; the team scope sits right under it and opens the team menu. Every page follows both. Chats ends with an All chats row; an empty list says what to do. | Sidebar 204 |
| People | A To confirm tab and a short box when Sidenote cannot tell our team from external, each with its reason. O and X answer; it asks once per person. | Pane 372 |
| Memory and Decisions | The decision inbox (Dream pattern). Memory is one ranked list of decisions, plans and facts, with tabs Needs you, In progress and Closed. Each row is one line: an unread dot, the source, the title in bold with a faint preview, what Sidenote already did, four small urgency bars and the time. Order is the priority. Hidden items sit under Sorted for later, each with its reason. Opening an item fills the page: chips, earlier mentions, a card with the question, what was said with quotes, and a suggested answer with its reason. A pill above the Ask bar holds the suggested answer: Enter accepts it, 1 and 2 pick, X rejects, J and K move. Holding Space records a spoken comment (Release to send, Esc cancels, T types). Sidenote then replies in the same thread with a revised version, what it will remember, and what else changes when you accept. | Column 640, rows 40 |
| Settings | Recording is a bring-your-own-model engine: voice activity, language detection, transcription, speakers; any step takes your model; transcription routes by language. Sync pairs by QR code or a six-digit code, Tailscale first, then Cloudflare Tunnel, OpenTunnel, same network; paired devices show their keys; `sidenote serve` sits under Advanced. Models and agents lists Claude Code, Codex, on this PC and any ACP agent, which does what, and what agents can touch. Workspaces and People panes added. | Column 700 |

The Details panel, the inbox rows (40 high) and the decision pill are the only new measurements. Add them
as named tokens in the lane that first ships them.

## The page

The page is self-contained: frame markup and the approved style sheets sit in one JSON
block, and each frame renders in its own shadow root. Figtree and Fraunces are embedded from
`assets/fonts/` so the page renders the same in any viewer.
