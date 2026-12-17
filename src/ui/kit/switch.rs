//! The locked switch primitive: a 34 by 20 track with a 16 point knob.
use super::tokens::{Elevation, Motion, Radius, Size, Space};
use crate::ui::theme::Palette;
use rune::{Cursor, El, el};

pub fn switch(on: bool, p: Palette) -> El {
    let (track, knob_fill, knob_left) = if on {
        (
            p.switch_on,
            p.switch_knob,
            Size::SWITCH_W - Space::X2 - Size::SWITCH_KNOB,
        )
    } else {
        (p.chip, p.faint, Space::X2)
    };
    let mut switch = el()
        .size(Size::SWITCH_W, Size::SWITCH_H)
        .radius(Radius::SWITCH)
        .fill(track)
        .motion(Motion::CONTROL)
        .role("switch")
        .focusable(true)
        .cursor(Cursor::Pointer)
        .child(
            el().size(Size::SWITCH_KNOB, Size::SWITCH_KNOB)
                .radius(Size::SWITCH_KNOB / 2.0)
                .fill(knob_fill)
                .motion(Motion::CONTROL)
                .pin(Some(knob_left), Some(Space::X2), None, None),
        );
    if !on {
        switch = switch.box_shadow(Elevation::ring(p.line));
    }
    switch
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use rune::{Cx, Env, Runtime, col, text::TextSystem};

    fn text_system() -> TextSystem {
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter"))
    }

    #[test]
    fn switch_geometry_reads_tokens() {
        let p = theme::palette(false);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            let p = *p;
            col()
                .child(switch(true, p).key("switch-on"))
                .child(switch(false, p).key("switch-off"))
        };
        let mut rt = Runtime::with_text(p, view, (160.0, 120.0), Env::default(), text_system());
        rt.frame(0.0);
        for (key, fill) in [("switch-on", p.switch_on), ("switch-off", p.chip)] {
            let rect = rt.presented(key).expect(key).0;
            assert_eq!(
                (rect[2], rect[3]),
                (Size::SWITCH_W, Size::SWITCH_H),
                "{key}"
            );
            let element = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .expect(key);
            assert_eq!(element.radius, Radius::SWITCH, "{key}");
            assert_eq!(element.fill, fill, "{key}");
        }
    }
}
