//! The locked notice primitive: a floating raised card with an optional mark,
//! title, body and action. The in-page banner surface shares the same look in a
//! column through `notice_surface`.
use super::tokens::{Elevation, Radius, Space, corner};
use crate::ui::{roles, theme::Palette};
use rune::{El, col, row};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NoticeVariant {
    Info,
    Problem,
}

fn fill(variant: NoticeVariant, p: Palette) -> rune::Color {
    match variant {
        NoticeVariant::Info => p.raised,
        NoticeVariant::Problem => p.warnbg,
    }
}

fn ring(variant: NoticeVariant, p: Palette) -> rune::Color {
    match variant {
        NoticeVariant::Info => p.line,
        NoticeVariant::Problem => p.warn,
    }
}

fn look(e: El, variant: NoticeVariant, p: Palette) -> El {
    let mut e = e
        .px(Space::X14)
        .py(Space::X12)
        .radius(corner(Radius::NOTICE))
        .clip_rounded(corner(Radius::NOTICE))
        .fill(fill(variant, p));
    for shadow in Elevation::card(ring(variant, p), p.shadow) {
        e = e.box_shadow(shadow);
    }
    e
}

/// The banner surface: the notice look on a column, for page-column notices that
/// stack extra lines and actions under the title.
pub fn notice_surface(variant: NoticeVariant, p: Palette) -> El {
    look(col().w_full().min_w(0.0), variant, p)
}

/// The floating notice row from the benchmark sheet.
pub fn notice(
    mark: Option<El>,
    title: impl Into<String>,
    body: Option<impl Into<String>>,
    action: Option<El>,
    variant: NoticeVariant,
    p: Palette,
) -> El {
    let ink = match variant {
        NoticeVariant::Info => p.ink,
        NoticeVariant::Problem => p.warn,
    };
    let mut copy = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(Space::X2)
        .child(roles::NAME.wrap(title.into(), ink).key("notice-title"));
    if let Some(body) = body {
        copy = copy.child(roles::META.wrap(body.into(), p.soft).key("notice-body"));
    }
    let mut notice = row()
        .w_full()
        .gap(Space::X10)
        .items_center()
        .children(mark)
        .child(copy);
    if let Some(action) = action {
        notice = notice.child(action);
    }
    look(notice, variant, p).role(if matches!(variant, NoticeVariant::Problem) {
        "alert"
    } else {
        "status"
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use rune::{Cx, Env, Runtime, el, text::TextSystem};

    fn text_system() -> TextSystem {
        TextSystem::new(theme::fonts(), (theme::SANS, "Inter"))
    }

    #[test]
    fn notice_geometry_reads_tokens() {
        let p = theme::palette(false);
        let view = |p: &Palette, _: &mut Cx<Palette>| {
            let p = *p;
            col()
                .child(
                    notice(
                        Some(el().key("mark").size(16.0, 16.0)),
                        "Saved",
                        Some("Your changes are on this device."),
                        None,
                        NoticeVariant::Info,
                        p,
                    )
                    .key("notice"),
                )
                .child(
                    notice_surface(NoticeVariant::Problem, p)
                        .key("banner")
                        .child(el().key("banner-content").size(10.0, 10.0)),
                )
        };
        let mut rt = Runtime::with_text(p, view, (380.0, 220.0), Env::default(), text_system());
        rt.frame(0.0);
        let notice_rect = rt.presented("notice").expect("notice").0;
        let mark = rt.presented("mark").expect("mark").0;
        assert_eq!(mark[0] - notice_rect[0], Space::X14);
        let elements = rt.elements();
        let title = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("notice-title"))
            .expect("title")
            .rect;
        let body = elements
            .iter()
            .find(|e| e.key.as_deref() == Some("notice-body"))
            .expect("body")
            .rect;
        assert_eq!(title[1] - notice_rect[1], Space::X12);
        let copy_centre = (title[1] + body[1] + body[3]) / 2.0;
        let mark_centre = mark[1] + mark[3] / 2.0;
        assert!((mark_centre - copy_centre).abs() <= 0.5);
        let element = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("notice"))
            .expect("notice");
        assert_eq!(element.radius, Radius::NOTICE);
        assert_eq!(element.fill, p.raised);
        let banner = rt.presented("banner").expect("banner").0;
        let content = rt.presented("banner-content").expect("content").0;
        assert_eq!(
            (content[0] - banner[0], content[1] - banner[1]),
            (Space::X14, Space::X12)
        );
    }
}
