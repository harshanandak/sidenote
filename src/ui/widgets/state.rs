//! Shared states for page content and short progress messages.
use super::{BannerKind, banner};
use crate::ui::{State, icons, roles, theme};
use rune::{El, col, row};
use rune_kit::Spinner;
use theme::Palette;

pub(in crate::ui) fn empty_state(title: &str, body: &str, action: Option<El>, p: Palette) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .items_start()
        .pt(40.0)
        .gap(4.0)
        .child(roles::COMPACT_SECTION.wrap(title, p.ink).w_full())
        .child(roles::SMALL.wrap(body, p.soft).w_full())
        .children(action.map(|action| action.mt(4.0)))
}

pub(in crate::ui) fn loading_state(label: &str, s: &State, p: Palette) -> El {
    let spinner = (!s.ask_settings.reduced_motion.get()).then(|| {
        Spinner::new()
            .size(icons::INLINE)
            .color(p.faint)
            .build(&theme::kit(&p))
            .key("loading-spinner")
            .a11y_hidden()
    });
    row()
        .items_center()
        .min_w(0.0)
        .gap(8.0)
        .children(spinner)
        .child(roles::CONTROL.wrap(label, p.soft).min_w(0.0))
}

pub(in crate::ui) fn error_state(title: &str, body: &str, retry: Option<El>, p: Palette) -> El {
    banner(title, body, BannerKind::Problem, p).children(retry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::widgets::quiet_button;
    use rune::{Env, Runtime, accesskit::Role};

    #[test]
    fn empty_state_has_title_body_and_optional_action() {
        let mut rt = Runtime::new(
            false,
            |has_action, _| {
                let p = theme::palette(false);
                empty_state(
                    "No meetings yet",
                    "Summaries will appear here.",
                    has_action.then(|| quiet_button("Open Meetings", "open-meetings", p)),
                    p,
                )
            },
            (360.0, 300.0),
            Env::default(),
        );
        for has_action in [false, true] {
            rt.update(|shown, _| *shown = has_action);
            rt.frame(0.0);
            let elements = rt.elements();
            let rect = |text| {
                elements
                    .iter()
                    .find(|el| el.text.as_deref() == Some(text))
                    .unwrap()
                    .rect
            };
            let [x, y, _, h] = rect("No meetings yet");
            assert_eq!(h, 20.0);
            let [body_x, body_y, ..] = rect("Summaries will appear here.");
            assert_eq!((x, y, body_x, body_y - (y + h)), (0.0, 40.0, 0.0, 4.0));
            assert_eq!(rt.find("open-meetings").is_some(), has_action);
        }
    }

    #[test]
    fn loading_state_respects_reduced_motion() {
        const LABEL: &str = "Reading your meetings...";
        let mut rt = Runtime::new(
            State::new(),
            |s, cx| {
                s.ask_settings.reduced_motion.set(cx.is_reduced_motion());
                loading_state(LABEL, s, theme::palette(false))
            },
            (360.0, 120.0),
            Env::default(),
        );
        for reduced in [false, true] {
            rt.set_system_reduced_motion(reduced);
            rt.frame(0.0);
            assert_eq!(rt.find("loading-spinner").is_none(), reduced);
            assert!(
                rt.elements()
                    .iter()
                    .any(|el| el.text.as_deref() == Some(LABEL))
            );
        }
    }

    #[test]
    fn error_state_uses_the_error_banner() {
        let mut rt = Runtime::new(
            (),
            |_, _| {
                let p = theme::palette(false);
                col()
                    .child(
                        banner("Read failed", "Try again.", BannerKind::Problem, p).key("banner"),
                    )
                    .child(
                        error_state(
                            "Read failed",
                            "Try again.",
                            Some(quiet_button("Retry", "retry", p)),
                            p,
                        )
                        .key("error"),
                    )
            },
            (360.0, 300.0),
            Env::default(),
        );
        rt.frame(0.0);
        let elements = rt.elements();
        let fill = |key| {
            elements
                .iter()
                .find(|el| el.key.as_deref() == Some(key))
                .unwrap()
                .fill
        };
        assert_eq!(fill("error"), fill("banner"));
        let tree = rt.accessibility_tree();
        assert_eq!(
            tree.nodes
                .iter()
                .filter(|(_, node)| node.role() == Role::Alert)
                .count(),
            2
        );
        assert!(rt.find("retry").is_some());
    }
}
