//! Monochrome marks for the Ask model picker and options control.
use rune::Icon;

macro_rules! mark {
    ($id:literal, $path:expr) => {
        Icon {
            name: concat!("provider-", $id),
            view: 24.0,
            body: concat!(
                r#"<path fill="none" stroke="currentColor" stroke-width="2" "#,
                r#"stroke-linecap="round" stroke-linejoin="round" d=""#,
                $path,
                r#""/>"#
            ),
        }
    };
}

static AUTO: Icon = mark!(
    "auto",
    "M10 4C11 8 12 9 16 10C12 11 11 12 10 16C9 12 8 11 4 10C8 9 9 8 10 4Z M17 14V20M14 17H20"
);
static CLAUDE: Icon = mark!(
    "claude",
    concat!(
        "M12 8V3 M14 9l2-3 M15.5 10.5l4-2 M16 12h3 ",
        "M15 14l5 3 M13.5 15l2 3 M12 16v5 M10 15l-2 3 ",
        "M9 14l-5 3 M8 12H5 M9 10L5 8 M10 9L8.5 6.5"
    )
);
static CODEX: Icon = mark!("codex", "M5 6l6 6-6 6 M13 18h6");
static OPENCODE: Icon = mark!("opencode", "M9 5l-5 7 5 7 M15 5l5 7-5 7");
static LOCAL: Icon = mark!(
    "local",
    "M6 5h12a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2Z M12 17v3 M9 20h6"
);
static OPENROUTER: Icon = mark!(
    "openrouter",
    "M4 12h5l5-5h6 M9 12l5 5h6 M17 4l3 3-3 3 M17 14l3 3-3 3"
);
static CHAT_COMPLETIONS: Icon = mark!("chat-completions", "M4 6h16v11H9l-5 3V6Z M8 10h8 M8 13h5");
static UNKNOWN: Icon = mark!("unknown", "M12 4a8 8 0 1 1 0 16 8 8 0 1 1 0-16Z M12 12h.01");

/// Look up an Ask agent or connection by its canonical lowercase ID.
pub(in crate::ui) fn provider_mark(id: &str) -> &'static Icon {
    match id {
        "auto" => &AUTO,
        "claude" => &CLAUDE,
        "codex" => &CODEX,
        "opencode" => &OPENCODE,
        "local" => &LOCAL,
        "openrouter" => &OPENROUTER,
        "chat-completions" => &CHAT_COMPLETIONS,
        _ => &UNKNOWN,
    }
}

#[cfg(test)]
mod tests {
    use crate::ui::{icons, theme};
    use rune::render::cpu_boot::{Scene, Target, paint};
    use rune::{Cx, El, Env, Icon, Runtime};
    use std::collections::HashSet;

    const MARKS: [(&str, &str); 8] = [
        ("auto", "provider-auto"),
        ("claude", "provider-claude"),
        ("codex", "provider-codex"),
        ("opencode", "provider-opencode"),
        ("local", "provider-local"),
        ("openrouter", "provider-openrouter"),
        ("chat-completions", "provider-chat-completions"),
        ("unlisted", "provider-unknown"),
    ];

    #[test]
    fn each_provider_id_has_a_distinct_mark() {
        let mut paths = HashSet::new();
        for (id, name) in MARKS {
            let mark = icons::provider_mark(id);
            assert_eq!(mark.name, name);
            assert_eq!(mark.view, 24.0);
            assert!(paths.insert(mark.body), "{id} repeats another path");
        }
    }

    #[test]
    fn unrecognized_ids_share_the_neutral_mark() {
        let fallback = icons::provider_mark("unlisted");
        for id in ["", "custom-provider"] {
            assert!(std::ptr::eq(icons::provider_mark(id), fallback));
        }
    }

    #[test]
    fn marks_paint_inside_their_box_in_both_palettes() {
        const SIDE: u32 = 24;
        const INSET: u32 = 4;
        type Sample = (&'static Icon, f32, theme::Palette);

        fn view(&(mark, size, palette): &Sample, _: &mut Cx<Sample>) -> El {
            rune::col()
                .fill(palette.bg)
                .pl(INSET as f32)
                .pt(INSET as f32)
                .child(icons::draw(mark, size, palette.soft).key("mark"))
        }

        for dark in [false, true] {
            let palette = theme::palette(dark);
            for (size, expected) in [(icons::INLINE, 14), (icons::ROW, 16)] {
                for (id, _) in MARKS {
                    let mut rt = Runtime::new(
                        (icons::provider_mark(id), size, palette),
                        view,
                        (SIDE as f32, SIDE as f32),
                        Env::new(dark, 1.0),
                    );
                    rt.frame(0.0);
                    let (rect, _) = rt.presented("mark").unwrap();
                    assert_eq!(rect, [4.0, 4.0, expected as f32, expected as f32]);

                    let scene = Scene::new(
                        &rt.instances,
                        &rt.text.atlas,
                        &rt.images,
                        (SIDE, SIDE),
                        rt.clear_color(),
                    );
                    let mut pixels = [0; (SIDE * SIDE * 4) as usize];
                    paint(&scene, &mut Target::new(&mut pixels, SIDE, SIDE), 1).unwrap();
                    let background = &pixels[..4];
                    let ink = pixels
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .enumerate()
                        .filter(|(_, pixel)| *pixel != background)
                        .map(|(i, _)| (i as u32 % SIDE, i as u32 / SIDE))
                        .collect::<Vec<_>>();
                    let inner = INSET + 1..INSET + expected - 1;
                    assert!(!ink.is_empty(), "{id} at {size}px, dark={dark}");
                    assert!(
                        ink.iter()
                            .all(|(x, y)| inner.contains(x) && inner.contains(y)),
                        "{id} touches its box edge at {size}px, dark={dark}"
                    );
                }
            }
        }
    }
}
