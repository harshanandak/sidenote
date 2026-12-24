use super::{
    COLUMN, Capture, El, FrameStyle, ImageRect, Palette, State, capture_place, capture_view_place,
    col, draw_marks, drop_place_restore, el, frame_image, pressable, remember_opener, roles, row,
    step_details, time,
};
use crate::ui::{
    kit::{
        segmented::{SegmentedVariant, segment, segment_label, segmented_track},
        tokens::{Radius, Space, corner},
    },
    widgets::plain_enter,
};
use rune::{Key, KeyEvent, Mods, SurfaceFit, Tx};
use rune_kit::{ScrollBar, ScrollBarStyle};
use sidenote::core::UiPrefs;

const STRIP: &str = "annotation-filmstrip";
const THUMB_WIDTH: f32 = 148.0;
const THUMB_HEIGHT: f32 = 92.0;
const THUMB_RADIUS: f32 = Radius::SEGMENT_COMPACT_ITEM;
const THUMB_GAP: f32 = Space::X12;
const STRIP_PADDING: f32 = Space::X4;
const LARGE_RADIUS: f32 = Radius::SWITCH;
pub(super) const RING_WIDTH: f32 = 2.0;
pub(super) const RING_OFFSET: f32 = 2.0;
const LEADING_STEPS: usize = 2;
pub(super) const BLOCKS_TAB: &str = "annotation-view-blocks";
pub(super) const FILMSTRIP_TAB: &str = "annotation-view-filmstrip";

/// Switches the view and keeps the keyboard on the tab that was pressed.
pub(super) fn show_view(s: &mut State, capture_key: &str, filmstrip: bool) {
    let (view, tab) = if filmstrip {
        ("filmstrip", FILMSTRIP_TAB)
    } else {
        ("blocks", BLOCKS_TAB)
    };
    remember_opener(s, capture_view_place(capture_key, view), tab);
    s.annotations.filmstrip = filmstrip;
}

pub(super) fn view_switch(s: &State, capture_key: &str, p: Palette) -> El {
    let options = [
        (false, "Blocks", BLOCKS_TAB),
        (true, "Filmstrip", FILMSTRIP_TAB),
    ];
    let segments = options
        .iter()
        .enumerate()
        .map(|(index, &(filmstrip, label, key))| {
            let capture_key = capture_key.to_owned();
            let selected = !s.annotations.transcript && s.annotations.filmstrip == filmstrip;
            let pick = move |s: &mut State, tx: &mut Tx| {
                if filmstrip != s.annotations.filmstrip {
                    show_view(s, &capture_key, filmstrip);
                    let mut prefs = UiPrefs::load(&s.store.root);
                    prefs.annotations_view = index;
                    if prefs.save(&s.store.root).is_err() {
                        s.annotations
                            .errors
                            .push("Could not save the annotation view.".into());
                    }
                }
                s.annotations.transcript = false;
                if filmstrip {
                    let step = s.annotations.filmstrip_step;
                    select_step(s, step, tx);
                }
            };
            segment(
                "annotation-view",
                segment_label(label, selected, SegmentedVariant::Regular, p).a11y_hidden(),
                None,
                selected,
                SegmentedVariant::Regular,
                p,
            )
            .key(key)
            .label(label)
            .grow(Space::X1)
            .justify_center()
            .checked(selected)
            .position_in_set(index + 1, options.len())
            .focus_selected(selected)
            .focus_ring(Space::X2, Space::X1, p.accent)
            .hover(p.button_hover)
            .on_press(pick.clone())
            .on_key(plain_enter(pick))
        });
    segmented_track(segments, SegmentedVariant::Regular, p)
        .key("annotation-view")
        .label("Annotation view")
        .w(148.0)
}

pub(super) fn on_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    let a = &s.annotations;
    let typing = tx.focused() == Some("ask-input")
        || s.search.focused
        || a.editing.values().any(|ed| ed.focused)
        || a.model.focused
        || a.notebooks.title.focused
        || a.notebooks.purpose.focused
        || a.notebooks.editing.values().any(|ed| ed.focused);
    if typing
        || a.transcript
        || a.menu_open
        || a.busy
        || a.note_open
        || a.review.is_some()
        || a.notebooks.selected.is_some()
        || a.notebooks.shared.is_some()
        || a.notebooks.picker.is_some()
        || e.mods != Mods::default()
    {
        return false;
    }
    let delta = match e.key {
        Key::Left | Key::Up => -1,
        Key::Right | Key::Down => 1,
        _ => return false,
    };
    let Some(capture) = a
        .captures
        .iter()
        .find(|c| Some(&c.folder) == a.selected.as_ref())
    else {
        return false;
    };
    let Some(last) = capture.data.keyframes.len().checked_sub(1) else {
        return false;
    };
    let current = a.filmstrip_step.min(last);
    let next = current.saturating_add_signed(delta).min(last);
    if next == current && matches!(e.key, Key::Up | Key::Down) {
        return false;
    }
    let filmstrip = a.filmstrip;
    let scroll_key = if a.open {
        "annotations-pane"
    } else {
        "meeting-scroll"
    };
    let frame_index = capture.data.keyframes[next].index;
    let place = capture_place(capture, if filmstrip { "filmstrip" } else { "blocks" });
    drop_place_restore(s, &place);
    if filmstrip {
        select_step(s, next, tx);
    } else {
        s.annotations.filmstrip_step = next;
        tx.scroll_into_view_in(scroll_key, format!("annotation-frame-{frame_index}"));
    }
    true
}

fn fitted_rect(box_w: f32, box_h: f32, image_size: [u32; 2]) -> Option<ImageRect> {
    let [iw, ih] = image_size;
    if iw == 0 || ih == 0 || box_w <= 0.0 || box_h <= 0.0 {
        return None;
    }
    let scale = (box_w / iw as f32).min(box_h / ih as f32);
    let w = iw as f32 * scale;
    let h = ih as f32 * scale;
    Some(ImageRect {
        x: (box_w - w) / 2.0,
        y: (box_h - h) / 2.0,
        w,
        h,
    })
}

fn thumb_key(index: usize) -> String {
    format!("annotation-thumbnail-{}", index + 1)
}

fn select_step(s: &mut State, index: usize, tx: &mut Tx) {
    s.annotations.filmstrip_step = index;
    if index < LEADING_STEPS {
        tx.scroll_to_x(STRIP, 0.0);
    } else {
        tx.scroll_into_view_in(STRIP, thumb_key(index));
    }
}

pub(super) fn view(s: &State, c: &Capture, width: f32, p: Palette) -> El {
    let steps = c.data.keyframes.len();
    let index = s.annotations.filmstrip_step.min(steps - 1);
    let frame = &c.data.keyframes[index];
    let thumb_width = THUMB_WIDTH.min(((width - 2.0 * STRIP_PADDING - THUMB_GAP) / 2.0).max(1.0));
    let thumb_height = thumb_width * (THUMB_HEIGHT / THUMB_WIDTH);
    let strip_width = (thumb_width + THUMB_GAP) * steps as f32 - THUMB_GAP + 2.0 * STRIP_PADDING;
    let mut thumbs = row().gap(THUMB_GAP).padding(STRIP_PADDING);
    for (i, frame) in c.data.keyframes.iter().enumerate() {
        let selected = index == i;
        let mut shot = el()
            .size(thumb_width, thumb_height)
            .clip_rounded(corner(THUMB_RADIUS))
            .fill(p.card);
        if s.annotations.selected.as_ref() == Some(&c.folder)
            && let Some(Ok(image)) = s.annotations.images.get(i)
        {
            shot = shot.pixels_fit(image.pixels(), SurfaceFit::Fit);
            if image.error().is_none()
                && let Some(rect) = image
                    .size()
                    .and_then(|size| fitted_rect(thumb_width, thumb_height, size))
            {
                let prefix = format!("annotation-thumb-{}", i + 1);
                for mark in draw_marks(c, frame, rect, true, &prefix) {
                    shot = shot.child(mark);
                }
            }
        }
        let ring = if selected {
            let inset = RING_WIDTH + RING_OFFSET;
            el().absolute(-inset, -inset)
                .size(thumb_width + 2.0 * inset, thumb_height + 2.0 * inset)
                .radius(corner(THUMB_RADIUS) + inset)
                .border(RING_WIDTH, p.ink)
        } else {
            el().absolute(0.0, 0.0)
                .size(thumb_width, thumb_height)
                .radius(corner(THUMB_RADIUS))
                .border(1.0, p.line)
        };
        let thumbnail = col().child(shot).child(ring);
        let number = i + 1;
        let timestamp = time(frame.t);
        let label_role = if selected {
            roles::TIME.bold()
        } else {
            roles::TIME
        };
        thumbs = thumbs.child(
            pressable(col().w(thumb_width).gap(Space::X6))
                .key(thumb_key(i))
                .label(format!("Step {number}, {timestamp}"))
                .checked(selected)
                .focus_ring(RING_WIDTH, RING_OFFSET, p.ink)
                .child(thumbnail)
                .child(label_role.line(timestamp, if selected { p.ink } else { p.soft }))
                .on_press(move |s: &mut State, tx: &mut rune::Tx| select_step(s, i, tx)),
        );
    }
    let strip = col()
        .key(STRIP)
        .w(width)
        .min_w(0.0)
        .scroll_x()
        .scroll_margin(STRIP_PADDING)
        .child(thumbs);
    // Rune can paint a collapsed scrollbar thumb as a one-pixel mark.
    let strip = if strip_width > width {
        strip.scroll_bar_styled(ScrollBarStyle::native(p.soft, p.ink).horizontal())
    } else {
        strip
    };
    col()
        .w(width)
        .gap(Space::X14)
        .key("annotation-filmstrip-view")
        .child(strip)
        .child(frame_image(
            s,
            c,
            index,
            frame,
            FrameStyle {
                width: width.min(COLUMN),
                radius: LARGE_RADIUS,
                selected: false,
                blocks: false,
            },
            p,
        ))
        .child(step_details(s, c, index, frame, p, true).w_full())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::kit::tokens::set_shape_prefs;
    use sidenote::core::{DEFAULT_CORNERS, RowHeight};

    #[test]
    fn view_switch_follows_the_corners_setting() {
        for (corners, want) in [(0u16, 0.0f32), (12, 9.0), (24, 18.0)] {
            set_shape_prefs(corners, RowHeight::Normal);
            let expected = corner(Radius::SEGMENTED);
            assert_eq!(expected, want, "corners={corners}");
            let mut rt = rune::Runtime::new(
                State::new(),
                |s, _| {
                    let p = crate::ui::theme::palette(false);
                    view_switch(s, "cap", p)
                },
                (240.0, 80.0),
                rune::Env::new(false, 1.0),
            );
            rt.frame(0.0);
            let elements = rt.elements();
            let el = elements
                .iter()
                .find(|e| e.key.as_deref() == Some("annotation-view"))
                .unwrap_or_else(|| panic!("missing annotation-view at corners={corners}"));
            assert_eq!(el.radius, expected, "annotation-view at corners={corners}");
        }
        set_shape_prefs(DEFAULT_CORNERS, RowHeight::Normal);
    }
}
