//! How things in Sidenote enter, leave, slide and answer a press.
//!
//! Rune already owns the clock: springs are solved per frame, a settled window asks for no
//! frames, Reduce Motion turns travel into a short fade, and an entrance plays only in a commit
//! the user caused. This file only names the moves, so a screen picks one instead of tuning
//! springs. Exits run shorter than entrances, and nothing here overshoots.
use super::tokens::Motion;
use rune::{Align, Color, Edge, El, Side, Spring, Transition, el};
use rune_motion::{SpringPair, Vec2};

/// Cadence for decorative loops that run for minutes, such as the recording pulse. Anything
/// that answers the user stays at the display's rate.
pub const AMBIENT_FPS: f32 = 30.0;

/// A page replacing another. The old page goes in the same frame, so only one page is ever laid
/// out, and the new one starts part-visible, so its text reads from the first frame.
pub fn route() -> Transition {
    let mut enter = Transition::offset(0.0, 4.0);
    enter.insertion.opacity = 0.4;
    Transition::asymmetric(enter, Transition::none())
        .springs(SpringPair::new(Motion::CONTROL, Spring::NONE))
}

/// A centred modal: a small scale about its middle, fading.
pub fn dialog() -> Transition {
    Transition::scale(0.96).springs(Motion::DIALOG)
}

/// The shade behind a modal or a drawer, on the modal's own timing.
pub fn scrim() -> Transition {
    Transition::opacity().springs(Motion::DIALOG)
}

/// A menu or popover growing out of the corner nearest the control that opened it.
pub fn popover(side: Side, align: Align) -> Transition {
    Transition::scale_anchor(0.96, trigger_corner(side, align)).springs(Motion::POPOVER)
}

/// The point of a popover nearest its trigger, in the popover's unit coordinates.
fn trigger_corner(side: Side, align: Align) -> Vec2 {
    let cross = match align {
        Align::Start => 0.0,
        Align::Center => 0.5,
        Align::End => 1.0,
    };
    match side {
        Side::Top => Vec2::new(cross, 1.0),
        Side::Bottom => Vec2::new(cross, 0.0),
        Side::Left => Vec2::new(1.0, cross),
        Side::Right => Vec2::new(0.0, cross),
    }
}

/// A toast rising into place above the Ask bar.
pub fn toast() -> Transition {
    Transition::offset(0.0, 12.0)
        .combined(Transition::opacity())
        .springs(Motion::TOAST)
}

/// A sidebar or drawer sliding in from the window's leading edge by its own width. It stays
/// solid until it is nearly out of sight.
pub fn drawer() -> Transition {
    Transition::move_edge(Edge::Leading)
        .fade_last(0.05)
        .springs(Motion::PANEL)
}

/// Marks `item` as the selected one of `group`: its fill is a pill that slides here from the
/// item selected before, under every label in the group. `group` is unique in the window.
/// Siblings need a transparent fill, or they would cover the pill as it passes.
pub fn selected(item: El, group: &str, radius: f32, fill: Color) -> El {
    selected_with(item, group, radius, fill, |pill| pill)
}

/// [`selected`] with more on the pill itself, such as a shadow.
pub fn selected_with(
    item: El,
    group: &str,
    radius: f32,
    fill: Color,
    pill: impl FnOnce(El) -> El,
) -> El {
    let edge = Some(0.0);
    // The item paints before its siblings and the pill before the item's own label, so every
    // label stays above the pill on its way.
    item.paint_order(-1).child(pill(
        el().key(format!("{group}-selected"))
            .pin(edge, edge, edge, edge)
            .radius(radius)
            .fill(fill)
            .paint_order(-1)
            .a11y_hidden()
            .matched(format!("{group}-selected"))
            .matched_in_place()
            .matched_motion(Motion::CONTROL)
            .transition(Transition::opacity().springs(Motion::POPOVER)),
    ))
}

#[cfg(test)]
#[path = "motion_tests.rs"]
mod tests;
