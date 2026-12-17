# SideNote on Rune: ergonomics, speed and motion

17 December 2026. Compares SideNote (`027d2248`, Rune `979e013d`) with three references, then lists what this change does and what it leaves for later.

Findings come from reading source at the revisions below. No frame times were measured for this document; the perf loop in `tools/perf/README.md` runs on the Linux boxes only.

| Reference | Revision read | What it is |
| --- | --- | --- |
| [rune.recipes](https://rune.recipes) (`R44VC0RP/rune.recipes`) | `34ebe8f` | Six small apps on Rune: Clip, Glam, Graft, Howl, Ronin, X. `runerecipes.com` does not resolve. |
| OpenCode desktop (`anomalyco/opencode`, `dev`, `packages/desktop`) | `f31f18c8`, Rune `ee8292ef` | The largest Rune app |
| Hex | `ca09423`, Rune `21b8b993` | SideNote's upstream |

## The main finding

Rune already has the frame-delta controller the brief asked for. Springs are solved analytically from elapsed time, an interrupted move keeps its velocity, Reduce Motion turns travel into a short fade, and `Runtime::frame` returns `false` once everything has settled, so the window stops drawing. A second controller in the kit would fight it.

What SideNote lacked was names. Its kit had no motion, so each screen tuned its own springs or took Rune's default fade: 0.3 s in, 0.24 s out, on every element. On a page change that kept the old page laid out and painted for 0.24 s after the press.

## What each reference teaches

### rune.recipes

- Graft names every spring in one theme file (popover 0.24 s, tab 0.28 s, panel 0.32 s) and screens use only the names. **Taken:** `kit/motion.rs` and the `Motion` tokens.
- Buttons shrink to 0.96-0.98 while held, icons to 0.94. **Taken:** 0.97 in the shared button shell.
- Hover lands at once and fades out over 0.1 s. **Later:** it changes every hover in the app, so it needs its own before and after pictures.
- Dialogs scale from 0.97 and fade. **Taken** as 0.96, which OpenCode and Hex both use.

### OpenCode

- A popover grows from the corner at its trigger in 0.12 s. **Taken:** `motion::popover(side, align)`, 0.16 s in and 0.12 s out.
- A dialog and its scrim share one pair of springs, 0.2 s in and 0.15 s out. **Taken.**
- Switching to a tab that is already loaded takes 0 ms. **Taken in part:** the content still changes in the same frame and only the selection pill moves. Sidebar rows stay instant.
- A sidebar's text does not rewrap as its width animates. **Taken:** the page holds its landing width, so it wraps once.
- Decorative loops run at 30 fps. **Taken** for the recording pulse, which ran at the display's rate for the whole meeting.
- Partial opacity on a large subtree needs an offscreen layer, so OpenCode dims a sidebar with a scrim instead. **Taken in part:** drawers stay solid until almost out of sight. The page entrance does fade, for 0.2 s. If that misses 60 Hz on the reference laptop, remove the opacity line in `motion::route()` and the slide remains.
- Work is memoised on narrow stamps, and retained regions are used only for leaf islands. **Later,** see below.

### Hex

- Modals scale from 0.96 with the scrim on the same spring. **Taken.**
- Content that unfolds starts at 0.4 opacity, so it can be read in the first frame. **Taken** for the page entrance.
- Handlers that should not animate say so with `tx.instant()`. SideNote mostly relies on Rune's rule that a commit with no user input behind it lands at once. **Kept,** with one exception: a toast that times out now asks to animate, since no input ever causes that commit.

## A. Ergonomics

| Before | Now |
| --- | --- |
| Motion chosen per screen: `ask::rise(8.0)`, `ask::rise(10.0)`, a hand-built `scale_anchor` | `motion::{route, dialog, scrim, popover, toast, drawer}` |
| Selected fill drawn by each control | `motion::selected(item, group, radius, fill)` |
| `dialog()` and `menu_surface()` had default fades | Built in, so a new screen gets them without asking |

For the coming People, Orgs, Teams, Projects and Chats views: build a page from kit controls, add its name to `route_key` in `src/ui/mod.rs`, and give each tab or segment group a unique name. No other motion code is needed.

Still costly: `view()` in `src/ui/mod.rs` picks the page with a long `if` chain, and `State` is one large struct that every handler can change. OpenCode's `step(state, event) -> effects` shape suits the Ask and recorder flows best. That is a refactor of its own.

## B. Rendering and memory

Done here:

- The old page is dropped in the frame of the press, so one page is laid out during a change, not two.
- The page's text wraps once when the sidebar opens or closes.
- The recording pulse is capped at 30 fps.
- Tests check that each control and overlay stops asking for frames once it settles.

Worth doing next, in this order, each measured on a Linux box first:

1. **Memoise the sidebar.** It is rebuilt on every commit, though its inputs change rarely. `rune::memo` with a stamp of page, counts, width and theme would skip it.
2. **Stop rebuilding the Rune kit theme.** `theme::kit()` runs twice per view. Its only input is the palette, which changes with the theme.
3. **Check long lists for virtual rows.** Transcript and meeting lists gain most.

## C. Motion reference

| Where | Move | In | Out |
| --- | --- | --- | --- |
| Page change | 4 pt rise, opacity from 0.4 | 0.2 s | none |
| Tab and segment selection | pill slides | 0.2 s | - |
| Switch | knob and track | 0.2 s | 0.2 s |
| Button press | scale to 0.97 | Rune's press spring | same |
| Menu, finder | scale from 0.96 at the trigger's corner, fade | 0.16 s | 0.12 s |
| Dialog and scrim | scale from 0.96, fade | 0.2 s | 0.15 s |
| Toast | 12 pt rise, fade | 0.3 s | 0.2 s |
| Sidebar, drawers | slide by own width | 0.32 s | 0.26 s |

Rules: exits are shorter than entrances, nothing bounces, and nothing waits for an animation to finish before it accepts input. All of it runs on Rune's shared engine, so Windows and Linux use the same code.
