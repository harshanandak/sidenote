//! Monochrome marks and provider logos for the Ask model picker and options control.
//! Claude and OpenAI paths come from `@lobehub/icons-static-svg` 1.73.0; see THIRD_PARTY.md.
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

macro_rules! filled_mark {
    ($id:literal, $fill_rule:literal, $path:expr) => {
        Icon {
            name: concat!("provider-", $id),
            view: 24.0,
            body: concat!(
                r#"<g transform="translate(2 2) scale(0.83333333)">"#,
                r#"<path fill="currentColor" fill-rule=""#,
                $fill_rule,
                r#"" d=""#,
                $path,
                r#""/></g>"#
            ),
        }
    };
}

static AUTO: Icon = mark!(
    "auto",
    "M10 4C11 8 12 9 16 10C12 11 11 12 10 16C9 12 8 11 4 10C8 9 9 8 10 4Z M17 14V20M14 17H20"
);
static CLAUDE: Icon = filled_mark!(
    "claude",
    "evenodd",
    "M4.709 15.955l4.72-2.647.08-.23-.08-.128H9.2l-.79-.048-2.698-.073-2.339-.097-2.266-.122-.571-.121L0 11.784l.055-.352.48-.321.686.06 1.52.103 2.278.158 1.652.097 2.449.255h.389l.055-.157-.134-.098-.103-.097-2.358-1.596-2.552-1.688-1.336-.972-.724-.491-.364-.462-.158-1.008.656-.722.881.06.225.061.893.686 1.908 1.476 2.491 1.833.365.304.145-.103.019-.073-.164-.274-1.355-2.446-1.446-2.49-.644-1.032-.17-.619a2.97 2.97 0 01-.104-.729L6.283.134 6.696 0l.996.134.42.364.62 1.414 1.002 2.229 1.555 3.03.456.898.243.832.091.255h.158V9.01l.128-1.706.237-2.095.23-2.695.08-.76.376-.91.747-.492.584.28.48.685-.067.444-.286 1.851-.559 2.903-.364 1.942h.212l.243-.242.985-1.306 1.652-2.064.73-.82.85-.904.547-.431h1.033l.76 1.129-.34 1.166-1.064 1.347-.881 1.142-1.264 1.7-.79 1.36.073.11.188-.02 2.856-.606 1.543-.28 1.841-.315.833.388.091.395-.328.807-1.969.486-2.309.462-3.439.813-.042.03.049.061 1.549.146.662.036h1.622l3.02.225.79.522.474.638-.079.485-1.215.62-1.64-.389-3.829-.91-1.312-.329h-.182v.11l1.093 1.068 2.006 1.81 2.509 2.33.127.578-.322.455-.34-.049-2.205-1.657-.851-.747-1.926-1.62h-.128v.17l.444.649 2.345 3.521.122 1.08-.17.353-.608.213-.668-.122-1.374-1.925-1.415-2.167-1.143-1.943-.14.08-.674 7.254-.316.37-.729.28-.607-.461-.322-.747.322-1.476.389-1.924.315-1.53.286-1.9.17-.632-.012-.042-.14.018-1.434 1.967-2.18 2.945-1.726 1.845-.414.164-.717-.37.067-.662.401-.589 2.388-3.036 1.44-1.882.93-1.086-.006-.158h-.055L4.132 18.56l-1.13.146-.487-.456.061-.746.231-.243 1.908-1.312-.006.006z"
);
static CODEX: Icon = filled_mark!(
    "codex",
    "evenodd",
    "M21.55 10.004a5.416 5.416 0 00-.478-4.501c-1.217-2.09-3.662-3.166-6.05-2.66A5.59 5.59 0 0010.831 1C8.39.995 6.224 2.546 5.473 4.838A5.553 5.553 0 001.76 7.496a5.487 5.487 0 00.691 6.5 5.416 5.416 0 00.477 4.502c1.217 2.09 3.662 3.165 6.05 2.66A5.586 5.586 0 0013.168 23c2.443.006 4.61-1.546 5.361-3.84a5.553 5.553 0 003.715-2.66 5.488 5.488 0 00-.693-6.497v.001zm-8.381 11.558a4.199 4.199 0 01-2.675-.954c.034-.018.093-.05.132-.074l4.44-2.53a.71.71 0 00.364-.623v-6.176l1.877 1.069c.02.01.033.029.036.05v5.115c-.003 2.274-1.87 4.118-4.174 4.123zM4.192 17.78a4.059 4.059 0 01-.498-2.763c.032.02.09.055.131.078l4.44 2.53c.225.13.504.13.73 0l5.42-3.088v2.138a.068.068 0 01-.027.057L9.9 19.288c-1.999 1.136-4.552.46-5.707-1.51h-.001zM3.023 8.216A4.15 4.15 0 015.198 6.41l-.002.151v5.06a.711.711 0 00.364.624l5.42 3.087-1.876 1.07a.067.067 0 01-.063.005l-4.489-2.559c-1.995-1.14-2.679-3.658-1.53-5.63h.001zm15.417 3.54l-5.42-3.088L14.896 7.6a.067.067 0 01.063-.006l4.489 2.557c1.998 1.14 2.683 3.662 1.529 5.633a4.163 4.163 0 01-2.174 1.807V12.38a.71.71 0 00-.363-.623zm1.867-2.773a6.04 6.04 0 00-.132-.078l-4.44-2.53a.731.731 0 00-.729 0l-5.42 3.088V7.325a.068.068 0 01.027-.057L14.1 4.713c2-1.137 4.555-.46 5.707 1.513.487.833.664 1.809.499 2.757h.001zm-11.741 3.81l-1.877-1.068a.065.065 0 01-.036-.051V6.559c.001-2.277 1.873-4.122 4.181-4.12.976 0 1.92.338 2.671.954-.034.018-.092.05-.131.073l-4.44 2.53a.71.71 0 00-.365.623l-.003 6.173v.002zm1.02-2.168L12 9.25l2.414 1.375v2.75L12 14.75l-2.415-1.375v-2.75z"
);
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

    const CLAUDE_PATH: &str = "M4.709 15.955l4.72-2.647.08-.23-.08-.128H9.2l-.79-.048-2.698-.073-2.339-.097-2.266-.122-.571-.121L0 11.784l.055-.352.48-.321.686.06 1.52.103 2.278.158 1.652.097 2.449.255h.389l.055-.157-.134-.098-.103-.097-2.358-1.596-2.552-1.688-1.336-.972-.724-.491-.364-.462-.158-1.008.656-.722.881.06.225.061.893.686 1.908 1.476 2.491 1.833.365.304.145-.103.019-.073-.164-.274-1.355-2.446-1.446-2.49-.644-1.032-.17-.619a2.97 2.97 0 01-.104-.729L6.283.134 6.696 0l.996.134.42.364.62 1.414 1.002 2.229 1.555 3.03.456.898.243.832.091.255h.158V9.01l.128-1.706.237-2.095.23-2.695.08-.76.376-.91.747-.492.584.28.48.685-.067.444-.286 1.851-.559 2.903-.364 1.942h.212l.243-.242.985-1.306 1.652-2.064.73-.82.85-.904.547-.431h1.033l.76 1.129-.34 1.166-1.064 1.347-.881 1.142-1.264 1.7-.79 1.36.073.11.188-.02 2.856-.606 1.543-.28 1.841-.315.833.388.091.395-.328.807-1.969.486-2.309.462-3.439.813-.042.03.049.061 1.549.146.662.036h1.622l3.02.225.79.522.474.638-.079.485-1.215.62-1.64-.389-3.829-.91-1.312-.329h-.182v.11l1.093 1.068 2.006 1.81 2.509 2.33.127.578-.322.455-.34-.049-2.205-1.657-.851-.747-1.926-1.62h-.128v.17l.444.649 2.345 3.521.122 1.08-.17.353-.608.213-.668-.122-1.374-1.925-1.415-2.167-1.143-1.943-.14.08-.674 7.254-.316.37-.729.28-.607-.461-.322-.747.322-1.476.389-1.924.315-1.53.286-1.9.17-.632-.012-.042-.14.018-1.434 1.967-2.18 2.945-1.726 1.845-.414.164-.717-.37.067-.662.401-.589 2.388-3.036 1.44-1.882.93-1.086-.006-.158h-.055L4.132 18.56l-1.13.146-.487-.456.061-.746.231-.243 1.908-1.312-.006.006z";
    const OPENAI_PATH: &str = "M21.55 10.004a5.416 5.416 0 00-.478-4.501c-1.217-2.09-3.662-3.166-6.05-2.66A5.59 5.59 0 0010.831 1C8.39.995 6.224 2.546 5.473 4.838A5.553 5.553 0 001.76 7.496a5.487 5.487 0 00.691 6.5 5.416 5.416 0 00.477 4.502c1.217 2.09 3.662 3.165 6.05 2.66A5.586 5.586 0 0013.168 23c2.443.006 4.61-1.546 5.361-3.84a5.553 5.553 0 003.715-2.66 5.488 5.488 0 00-.693-6.497v.001zm-8.381 11.558a4.199 4.199 0 01-2.675-.954c.034-.018.093-.05.132-.074l4.44-2.53a.71.71 0 00.364-.623v-6.176l1.877 1.069c.02.01.033.029.036.05v5.115c-.003 2.274-1.87 4.118-4.174 4.123zM4.192 17.78a4.059 4.059 0 01-.498-2.763c.032.02.09.055.131.078l4.44 2.53c.225.13.504.13.73 0l5.42-3.088v2.138a.068.068 0 01-.027.057L9.9 19.288c-1.999 1.136-4.552.46-5.707-1.51h-.001zM3.023 8.216A4.15 4.15 0 015.198 6.41l-.002.151v5.06a.711.711 0 00.364.624l5.42 3.087-1.876 1.07a.067.067 0 01-.063.005l-4.489-2.559c-1.995-1.14-2.679-3.658-1.53-5.63h.001zm15.417 3.54l-5.42-3.088L14.896 7.6a.067.067 0 01.063-.006l4.489 2.557c1.998 1.14 2.683 3.662 1.529 5.633a4.163 4.163 0 01-2.174 1.807V12.38a.71.71 0 00-.363-.623zm1.867-2.773a6.04 6.04 0 00-.132-.078l-4.44-2.53a.731.731 0 00-.729 0l-5.42 3.088V7.325a.068.068 0 01.027-.057L14.1 4.713c2-1.137 4.555-.46 5.707 1.513.487.833.664 1.809.499 2.757h.001zm-11.741 3.81l-1.877-1.068a.065.065 0 01-.036-.051V6.559c.001-2.277 1.873-4.122 4.181-4.12.976 0 1.92.338 2.671.954-.034.018-.092.05-.131.073l-4.44 2.53a.71.71 0 00-.365.623l-.003 6.173v.002zm1.02-2.168L12 9.25l2.414 1.375v2.75L12 14.75l-2.415-1.375v-2.75z";

    #[test]
    fn brand_logos_are_filled_with_exact_source_paths() {
        for (id, name, path) in [
            ("claude", "provider-claude", CLAUDE_PATH),
            ("codex", "provider-codex", OPENAI_PATH),
        ] {
            let mark = icons::provider_mark(id);
            assert_eq!(mark.name, name);
            assert!(mark.body.contains(r#"fill="currentColor""#));
            assert!(mark.body.contains(r#"fill-rule="evenodd""#));
            assert!(!mark.body.contains("stroke="));
            let quoted = format!(r#"d="{path}""#);
            assert!(mark.body.contains(&quoted), "{id} path differs from source");
        }
    }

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
