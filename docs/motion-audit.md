# Motion audit (Wave 5b, against rune-motion at pin 3d037b4)

Method: ported-portion of `scripts/motion-audit` — inventoried every
animation/transition/wake in `src/ui` (grep for `transition(`, `.motion(`,
`rune_motion`, `Spring::`, `Curve::`, `LoopSpec`, `Spinner`, `wake_after`,
`reduced_motion`), classified against `crates/rune-motion` tokens
(`INSTANT/SNAP/SETTLE/REFLOW/GLIDE/MORPH/POP/DRIFT`, `pair::*`, `CSS_ENTER`
150 ms `.2,.8,.2,1`, `CSS_EXIT`, `REDUCED_FADE` 180 ms) and the demo/example
usage in the pinned rune checkout. Framework facts relied on below: the
rune-motion store reduces every new animation by property class under
Reduce Motion (spatial/scale/blur -> instant, opacity/color/presence ->
`REDUCED_FADE`), and periodic loops hold their first pose but stay active
(requesting frames), so a loop that must be calm has to not be attached.

## Matches (already token/framework conformant, unchanged)

| Site | What |
| --- | --- |
| `src/ui/ask.rs:218-231` | Ask card `motion_policy`: `pair::SNAP` enter/exit, `Spring::NONE` + instant chips under reduced |
| `src/ui/ask.rs:289-298` | `focus_open`: `tx.animated()` + `tx.motion(SNAP)` only on open-state change, `NONE` under reduced |
| `src/ui/ask.rs:146-147,461` | user message / thread slide on `pair::GLIDE` |
| `src/ui/ask.rs:378,235-243` | progress `rise()` = `pair::SNAP` offset+opacity |
| `src/ui/ask.rs:779-782,829-830` | ask menus: opacity on `pair::SNAP`, `Transition::none()` under reduced, kit `overlay` token |
| `src/ui/ask.rs:1801,1827-1828,1857-1859` | send/stop `blur_replace` on `pair::SNAP`, `opacity_motion(SNAP)`, paint spring from policy |
| `src/ui/ask.rs:1650` | `poll_scroll`: `tx.animated()` only when scroll-shown state flips |
| `src/ui/finder.rs:498`, `src/ui/widgets.rs:841` (toast) | `ask::rise` SNAP; travel is reduced by the framework |
| `src/ui/live.rs:1918` (dev numbering), `src/ui/widgets/state.rs:21` | spinners gated off entirely under reduced (loop would otherwise stay active) |
| `src/ui/live.rs:2000-2010` | live panel: offset+opacity on `pair::SNAP`, `Transition::none()` under reduced |
| `src/ui/live.rs:2254`, `src/ui/meeting/reading.rs:181` | segmented controls on kit `control` token (SNAPPY) via `token_motion` |
| `src/ui/widgets.rs:113-114` | menus: `scale_anchor(0.96)` on `pair::SNAP` + kit `overlay` token |
| `src/ui/rows.rs:78,106-110` | row shell/tick: `Spring::NONE` instant hover, `group_opacity` hover crossfade (kit curve) |
| `src/ui/rows.rs:189-191` | status icon `blur_replace` on `pair::SNAP`, transition omitted under reduced |
| `src/ui/rows.rs:259` | row body `SETTLE` token (framework reduces by class) |
| `src/ui/nav.rs:789`, `src/ui/memory.rs:1575` | intentional `Transition::none()` (instant popover/status swaps keep focus/layout honest) |
| `src/ui/widgets.rs:201`, `src/ui/meeting/reading.rs:444`, `src/ui/meeting/sections.rs:113` | `group_opacity` hover reveals (kit-default hover curve) |
| `src/ui/mod.rs:2173` | `tx.animated()` only for first streamed text/finish of a live Ask |

## Deviated — fixed in this lane

| Site | Deviation | Fix |
| --- | --- | --- |
| `src/ui/ask.rs:228` | chip fade hand-rolled `Curve::tween(0.12, ENTER)` | `tokens::CSS_ENTER` (test retimed 180->220 ms landed) |
| `src/ui/ask.rs:149` | assistant message bare `Transition::opacity()` (implicit spring) | `.springs(pair::SNAP)`, same as ask menus |
| `src/ui/rows.rs:222-226` | hand-rolled `Spring::new(0.18, 0.0)` for reduced title | `tokens::INSTANT` (framework maps its color lane to `REDUCED_FADE`) |
| `src/ui/rows.rs:175-178` | save line bare `Transition::opacity()` | `.springs(pair::SNAP)` |
| `src/ui/meeting/sections.rs:129` | marks hover hand-rolled `Curve::tween(0.16, EASE_OUT)` | `tokens::CSS_ENTER` |
| `src/ui/meeting/sections.rs:61,88-95` | glow `Sequence` (0.66 s) played under reduced motion and kept requesting frames while invisible | glow not built under reduced (`Visit.reduced`, set by `sync` from `ask_settings.reduced_motion`) |
| `src/ui/meeting/reading.rs:778-784` | meeting-rail task rows passed hardcoded `reduced=false` | pass `s.ask_settings.reduced_motion.get()` |
| `src/ui/nav.rs:905-911,982` | recording dot `LoopSpec::opacity` pulse attached under reduced; periodic loops stay active, so idle kept requesting frames | `live_recording_dot(size, reduced, p)`: static dot under reduced |
| `src/ui/widgets.rs:483` | `BannerKind::Working` unconditional kit `Spinner` loop | static `dot(6.0, ink)`, matching notes-status working progress |
| `src/ui/mod.rs:2315-2328` | hand-rolled ticker: while an Ask was live and visible, `poll` returned `changed=true` on every poll (full view rebuild per frame) so the elapsed-seconds label could tick | rebuild only when the displayed second changes; `tx.wake_after(1s)` while live (`shown_seconds` in `ask_settings.rs:53`) |

## Hand-rolled timers reviewed — not animation loops, kept

All `tx.wake_after` sites are one-shot/deadline wakes that return
`changed=false` when nothing is due; none repaints per frame:
toast expiry (`more.rs:63`, `mod.rs:2276`), highlight expiry
(`mod.rs:2342`), listener probe every 5 s (`updates.rs:218`),
relay presence/expiry (`relay.rs:294,332`), prompt-library debounce
(`prompt_library.rs:160`), board live line (`tasks_board.rs:387`),
notes-failure recheck (`live/parts.rs:527`), Hex stop/connection
deadlines and recovery backoff (`hex.rs:1850,1867`,
`hex/connection.rs:195,243,246`, `hex/connection/stop.rs:547`),
speech-host progress poll on its settings page (`hex/settings.rs:338`),
runner-refresh input defer (`ask.rs:1096`, immediate one-shot),
settle-toast (`mod.rs` poll). The save-arming thread in
`live.rs` (`live_arm_save`) wakes once per edit burst, not per frame.

Excluded by the lane boundary: `src/meeting_icon/nub.rs` hand-rolled
level-meter spring/smoothing and waveform phase (recording/dictation
surface; not touched).

## Idle/reduced verification

`Runtime::frame(dt)` returns whether motion is still requesting frames.
New fake-clock tests drive each animated component to completion and then
assert 30 consecutive idle frames return `false`:

- `ask_motion_idle_frames_stop_after_settle`,
  `ask_motion_reduced_idle_frames_stop_at_once` (`ask_switch_tests.rs`)
- `sheet_motion_settles_to_idle` (`rows.rs`, reduced and not)
- `glow_sequence_finishes_and_the_page_goes_idle`,
  `glow_sequence_is_absent_under_reduced_motion` (`meeting/sections.rs`)
- `recording_dot_is_static_and_idle_under_reduced_motion` (`nav.rs`;
  also asserts the non-reduced loop intentionally keeps animating)
