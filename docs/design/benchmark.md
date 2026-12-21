# UI benchmark contract

`docs/design/benchmark.html` is the locked visual reference for the desktop UI. Open it
in a browser; the Light/Dark switch at the top changes every app frame. It supersedes
`reviews/hex-meetings-2026-11-30/design-2026-11-30.html`, which stays outside git as
history.

## Rules for UI lanes

- Build against the frame for your area. If the code and the benchmark disagree, the
  benchmark wins. If the benchmark says nothing, keep what ships and remove rather than add.
- Use the tokens in `src/ui/kit/tokens.rs`, the colours in `src/ui/theme.rs` and the
  text roles in `docs/design/typography.md`. The benchmark adds two tokens:
  `Size::MEETING_BAR` 40 with `Radius::MEETING_BAR` 20, and `Size::INSPECTOR` 300. The
  dock reuses `Space::X10` for its gap and `Space::X18` for its bottom offset.
- Attach light and dark composed PNGs at 1320 × 820 for every changed screen and compare
  them with the matching frame before asking for review. The page's Size switch renders
  every frame at 1320 × 820 for a side-by-side comparison.
- A change to the benchmark itself is its own PR. Don't edit it inside an implementation PR.

## What the benchmark locks

| Area | Locked behaviour |
|---|---|
| 1 Meeting bar | One 40 px pill (wave and pause button), with no time and no "Recording" label. It sits in the bottom dock above the Ask bar, and both centre on the main column, which excludes the right panel. |
| 2 Recording and Paused | Recording shows a moving olive wave. Paused shows an amber fill, a still amber line, "Paused", **Resume** and **Generate notes**. The time stays in the sidebar live row, which turns amber. States cross-fade in 180 ms, or switch instantly with reduced motion. Actions show a 2 px olive focus ring. |
| 3 Ending | The meeting has no Stop or End button. It ends only with Generate notes, or with New meeting while paused. |
| 4 Tabs | An empty tab is hidden: the empty Your notes tab never shows. Transcript drops "To search this transcript, ask below." Summary drops "… to add notes". |
| 5 Sidebar | Search, New meeting and the live row come first. Next are Home, Notes, Tasks, People and Memory, then the Projects \| Chats switch, then the profile, sync and Settings. Only Memory shows a count. |
| 6 Projects and Chats | The switch stays fixed while the list cross-fades in place. An empty list shows "No chats yet." There is no floating "All Chats 0". |
| 7 Ask bar | The bar is 640 × 48, radius 24, with a scope chip, "Ask anything" and a send button. It is identical on every page except Settings, where it is hidden, and it has no scrim or fade band. |
| 8 People | The list is grouped by team in 48 px rows (`ROW_TALL`). The 300 px person panel shows facts, next and recent meetings, what you owe them and what is remembered. |
| 9 Memory | Memory has Decisions and Remembered tabs. Your memory notes come first. Tidy up merges duplicates and forgets stale facts, changes nothing until you apply, and can be undone. |
| 10 Decisions | The queue ranks contradictions first, then replacements, then other high-impact decisions. One card at a time shows the quote, source, Accept (the default, filled), Edit and Not a decision. The next card slides in, with A/E/X/J/K shortcuts. The count shows once, in the sidebar. Facts Sidenote is sure of are remembered automatically, and one quiet line lists them with Review and Undo. |
| 11 Settings | The five sidebar groups and 13 pages of `Page::ALL` stay, with their feature and channel gates. Panes become grouped 44 px rows covering Recording (native recorder and speech model), Sync (`sidenote serve`, the tunnel and device keys), Models and agents (ACP and CLI runners) and General (workspaces and spaces). No pane says "Hex". |
