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
| Ask bar | Same bar on every page, no backdrop. `@` picks the scope (meeting, project, person, workspace, Memory) and leaves a token in the input; the scope chip follows. `/` opens saved prompts. | Menu 330 wide |
| Sidebar | One workspace row above Projects and Chats opens the workspace and space menu. Chats ends with an All chats row; an empty list says what to do. | Sidebar 204 |
| People | A To confirm tab and a short box when Sidenote cannot tell our team from external, each with its reason. O and X answer; it asks once per person. | Pane 372 |
| Memory and Decisions | The decision inbox: one summary line, tabs Needs you, Worth seeing, Sorted for later, Remembered. One-line rows with a faint context line and relative time; order is the priority, no badges. Hidden items say why. The pane shows the quote, what will be remembered and what it replaces. Keys A E S D, J K, Z; decisions pick 1 or 2, Enter confirms, R asks. | Pane 420 |
| Settings | Recording is a bring-your-own-model engine: voice activity, language detection, transcription, speakers; any step takes your model; transcription routes by language. Sync pairs by QR code or a six-digit code, Tailscale first, then Cloudflare Tunnel, OpenTunnel, same network; paired devices show their keys; `sidenote serve` sits under Advanced. Models and agents lists Claude Code, Codex, on this PC and any ACP agent, which does what, and what agents can touch. Workspaces and People panes added. | Column 700 |

The Details panel, the 420 pane and the inbox rows are the only new measurements. Add them
as named tokens in the lane that first ships them.

## The page

The page is self-contained: frame markup and the approved style sheets sit in one JSON
block, and each frame renders in its own shadow root. Figtree and Fraunces are embedded from
`assets/fonts/` so the page renders the same in any viewer.
