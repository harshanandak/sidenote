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
- Products show their real logo, shape unchanged: Claude for Claude Code, OpenAI for Codex, Tailscale. Claude is `#d97757` in menus and Settings, and the soft text colour in the Ask bar. They replace
  the drawn marks in `src/ui/icons/providers.rs`. The paths come from `@lobehub/icons-static-svg` 1.73.0 (Claude, OpenAI)
  and `simple-icons` 13.21.0 (Tailscale). Check each brand's usage rules before shipping.
- Other icons are Solar Linear from `src/ui/icons/solar.rs` at the Regular weight (1.8), except the small filled play and pause in the recording capsule. Window
  controls stay the OS caption glyphs. The status rings and the logo are drawn as before.

## What changed

| Area | Change | Sizes |
| --- | --- | --- |
| Home | One sentence on how the day looks. Left column: Today (meetings, the next one highlighted) and Needs you, which mixes tasks and Memory questions, most urgent first, four at most. Right column: Projects, Teams and New in Memory, three rows each at most; every line says what changed or what you are waiting for. A project or team with nothing new stays off Home. With a team picked, Home follows it and Teams becomes its People. A quiet day gets shorter. In a narrow window the right column goes below the left. | Width 920, right column 320, gap 56, rows 36 |
| Notes | Meetings, your own notes and screen annotations are one thing: a note. See "One note". The list shows time, title, a picture count, people and project; no type icons, task counts or lengths. | Width 920, rows 36 |
| Meeting note | Your notes is hidden while empty. The side panel starts closed and opens from the title bar; Sidenote remembers the choice. It shows To close and Your tasks, one line per row and three rows at most, then Everyone else, People and Remembered as closed rows with a count; one opens at a time. Nothing shows twice: To close sits in the panel while it is open and at the top of the Summary while it is closed. While recording, the panel holds To close, From the invite and People. The note and the Ask bar are the same width and share both edges, panel open or closed. The template name moves to the ... menu. In the transcript each person has one colour, on the avatar and the name, and keeps it in every meeting; the name shows once per turn with a small time beside it, and clicking the time plays from there. No transcript hint line. Under the title: the date and the project only. People are in the side panel; a status shows only while something is running or has failed. | Panel 304, rows 32, column 640, transcript avatar 24, time 11 |
| Recording and paused | The wave capsule shows only while a meeting is running. New note or Ctrl+N starts the meeting: the page opens already recording, with no second button. If a calendar meeting is on or about to start, the note takes its name, people and project. Recording: the wave moves, the timer counts. Pointing at the capsule swaps the wave for pause bars in the same space. Paused: a filled play icon takes the place of the wave and the time goes grey; clicking the capsule resumes, and its tooltip and screen reader label say Resume. The capsule keeps one size in every state. The capsule wave drops the logo's hooked left end, still or moving. Generate notes sits above the bar. The meeting ends only on Generate notes or New note. No Recording badge. | Ask bar 640 x 48 |
| Ask bar | Same bar on every page, no backdrop: the input, the model mark and one round button. The model mark, icon only, opens one menu for the model and what to ask about. The placeholder says the context ("Ask about this meeting"). The button is a mic at rest and send once there is text. While you talk, a soft filled wave runs across the whole bar under the words and follows loudness; the model mark steps aside. With reduced motion the wave stays still. `@` also picks the context (meeting, project, person, workspace, team, Memory) and leaves a token in the input. `/` opens saved prompts. Hold Space anywhere outside a text field to talk; the words appear as you speak. Letting go leaves the text for Enter; a setting sends it right away. | Buttons 32, model menu 240, `@` and `/` menus 280, menu rows 32 |
| Sidebar | Diary moves into the main group after Notes; no separate gap. Memory shows how many items need you. As in the approved Round 17, the workspace is the top row in place of the wordmark (logo, name, chevron) and opens the workspace menu; the team scope sits right under it and opens the team menu. Every page follows both. Chats ends with an All chats row; an empty list says what to do. One grid for every row: icons share a column, text starts at 36, counts and arrows end at the same edge. The settings sidebar uses the same grid. The workspace and team menus list names only, one line each; counts, explanations and suggested teams are in Settings and on the People page. | Sidebar 204, rows 32, side padding 10, icon 16, gap 10, radius 8, menus 220 |
| People | A To confirm tab and a short box when Sidenote cannot tell our team from external, each with its reason. O and X answer; it asks once per person. | Pane 372 |
| Memory | A list on the left, the right panel for the detail. Two tabs: To close and Kept. A row is one line: what it is, the question, when. The panel shows one question, why, the choices with who said what and what each changes, and one main button. Enter takes the suggestion, 1 and 2 pick, X rejects, J and K move. Hold Space and say what to change: the same panel shows what Sidenote will keep and what else changes; Z undoes it. Review by voice keeps listening and moves down the list; Esc stops. Kept items show where they came from, where they are used and what they replaced. There is no separate decision page. Every meeting, person and project page shows a To close section, and one spoken sentence can close several items there. | Column 560, rows 40, kept rows 34, panel 372, To close rows 34 |
| Settings | Recording is a bring-your-own-model engine: voice activity, language detection, transcription, speakers; any step takes your model; transcription routes by language. Voice sets hold Space, what happens on letting go, Review by voice and the models it uses on this PC. Sync adds a phone, a laptop or a server; see "Adding a device". Models and agents lists Claude Code, Codex, on this PC and any ACP agent, which does what, and what agents can touch. Workspaces and People panes added. Appearance has three tabs; see "Appearance". | Column 700 |

The side panel and its rows (32 high), the Memory rows (40 high), the Memory panel (372 wide) and the To close section (rows 34 high) are the only new measurements. Add them
as named tokens in the lane that first ships them.

## One note

This follows the owner picks of 2026-11-29 (33 and 19): Notes holds meetings, personal notes and annotations; an annotation is part of a note, on the meeting page layout.

| What a note holds | Where it shows |
| --- | --- |
| Talk | Transcript, and the Summary written from it |
| Writing | Your notes |
| Marked pictures | Steps, and beside the point they explain in the Summary |

- A tab appears with the first thing it holds, so a written note has no tabs and a meeting without pictures has no Steps.
- There is no type to choose. New note or Ctrl+N opens a note that is already listening. This replaces the three-way New note menu. If nobody speaks, the recording is dropped and the written note stays.
- Mark the screen is an icon in the title bar of a note, and F9 anywhere. The picture lands where you are writing. With no note open it makes a new one. The ... menu can move a picture to another note.
- A picture belongs to one note. People, projects and tasks can link to it from anywhere.
- Marks are a dark outline with a white edge and a number, in light and dark. What you said near a mark becomes its text.
- Steps has two views, Filmstrip (148 wide strip, one picture at 640) and Blocks (picture 260, text beside it). Arrow keys move between steps. Each step can become a task or a memory; both keep the picture as their source and open the note at that step.
- One bar while marking: the capsule, Draw, Pick an area, Undo, Add to note, Discard. It needs a change in the recording engine, which draws its own bar today. Until then, keep that bar and the timer pill.
- Stored files stay as they are. The mixed list already exists in `src/core/note_catalog.rs`; old captures open as notes that hold only pictures. Work is tracked in #667 and #508.

## Appearance

Users can change how Sidenote looks, down to each token. Changes show straight away and Ctrl+Z undoes them.

| Tab | What it holds |
| --- | --- |
| Theme | Light, Dark or Match Windows, then one theme for light and one for dark. Olive, Olive soft, Sage, Lime, Rose; Olive charcoal, Olive layers, Charcoal, Lime, Rose. Customise starts a theme of your own. A theme can be saved to a file and opened on another PC. |
| Colours | Twenty tokens in plain words with their colour code: page, text, accent, sidebar, status. Light and dark are separate. Clicking a row opens the picker, which shows the token name. |
| Text and shape | App and title font, text size, line height, corners, row height, sidebar and note width, icon lines, shadows, movement. A sample at the top follows every change. |

- Built-in themes never change. The first edit makes My theme, a copy of the one picked.
- A dot marks a changed token. Each token resets by itself; Reset all goes back to the starting theme.
- The remaining colours in `src/ui/theme.rs` (hover, pressed, borders, soft fills) follow from these twenty.
- When text falls below 4.5 to 1, the picker says it is hard to read and offers the nearest colour that passes. It does not block the choice.
- Today the app has Light, Dark and Match Windows. `ThemePreset` already has Olive, Lime, Rose (`RoseClay`) and Custom; the other themes are palettes from the approved design sheets and are new to the app.

## Adding a device

| Device | How it joins |
| --- | --- |
| Phone | Scans the QR code, or types the eight digit code. |
| Laptop | On first start: Use your notes on this laptop. One click if both are on the same Tailscale network, otherwise type the code from Settings, Sync. |
| Server or VM | Run `sidenote pair` over SSH. It prints an eight digit code to type in Settings, Sync, Server. No window or browser. |

Both sides show the same three words, and the device that already has the notes must confirm.
There is no account or password. Tailscale is the default; Cloudflare Tunnel, OpenTunnel and
same network only are in the same menu.

Today the app has the eight digit code, the ten minute limit and a check on both devices
(`docs/self-host-relay.md`). Still to build: `sidenote pair`, finding a laptop over Tailscale,
the first start screen, and words in place of the current hex phrase. Three words are drawn as
an example; the security review of that lane sets how many are needed.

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
