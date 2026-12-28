//! Colours, fonts and the type scale. Named base colours feed meaning tokens, which the
//! component palette maps to the fields used by today's renderers. The caller supplies the
//! light/dark setting. The default palette is Olive, built on a shared base.
//! docs/design/typography.md lists the text contrast ratios.
use rune::{Color, Family, TextStyle};
use rune_kit::{Kit, PaletteSeed};

#[cfg(test)]
use sidenote::core::ThemePreset;
use sidenote::core::{DarkTheme, LightTheme};

#[derive(Clone, Copy)]
pub struct Palette {
    /// The reading page.
    pub bg: Color,
    /// Surfaces: the Ask pill, its thread and inputs.
    pub card: Color,
    /// Floating details and help hints on the meeting page.
    pub raised: Color,
    /// The quiet inset fill for the current region.
    pub side: Color,
    pub ink: Color,
    pub body: Color,
    pub soft: Color,
    /// The dimmest text: facts, placeholders and small notes. Still 4.5:1 on its fills.
    pub faint: Color,
    pub line: Color,
    pub mark: Color,
    /// Focus ring. The primary button uses its own fill.
    pub accent: Color,
    /// The logo tip uses the focus-ring colour of its surface.
    pub logo_accent: Color,
    /// Preset link colour. Classic uses the current page ink.
    pub link: Option<Color>,
    pub ok: Color,
    pub okbg: Color,
    pub task_status: Color,
    pub warn: Color,
    pub warnbg: Color,
    pub open: Color,
    /// Hover fills, count pills and quiet buttons.
    pub chip: Color,
    /// The selected row in a list.
    pub sel: Color,
    pub hit: Color,
    pub shadow: Color,
    /// Dims the page under a modal, dark enough that page headings do not compete with it.
    pub scrim: Color,
    /// The primary button and its contrasting ink.
    pub button_fill: Color,
    pub button_ink: Color,
    /// Classic uses the positive status green for an enabled switch in both modes.
    pub switch_on: Color,
    /// The enabled knob uses a colour that contrasts with the track.
    pub switch_knob: Color,
    pub button_border: Color,
    pub danger: Color,
    pub danger_border: Color,
    pub button_hover: Color,
    pub button_pressed: Color,
    pub button_primary_hover: Color,
    pub button_primary_pressed: Color,
    /// The selected segment fill. Light is the card surface; dark sits above the chip track.
    pub segment_on: Color,
    /// The text-field edge. Light is the strong border; dark clears the card and chip fills.
    pub field_line: Color,
    /// Stable per-person inks for transcript avatars and speaker names.
    pub people: [Color; 6],
}

impl Palette {
    /// Dark palettes put light ink on dark surfaces.
    pub(super) fn is_dark(self) -> bool {
        self.ink.luminance() > self.card.luminance()
    }
}

fn hex(value: &str) -> Color {
    rune::color::hex(value).expect("valid theme colour")
}

/// A tiny deterministic FNV-1a hasher for memo fingerprints. `DefaultHasher`
/// is SipHash with per-thread keys, so its output is not stable enough to key
/// a memo across frames on different threads; this one is.
#[derive(Clone, Copy)]
pub(super) struct Fnv(u64);

impl Fnv {
    pub(super) fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    pub(super) fn bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 ^= u64::from(byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    pub(super) fn text(&mut self, text: &str) {
        self.value(text.len() as u64);
        self.bytes(text.as_bytes());
    }

    pub(super) fn value(&mut self, value: u64) {
        self.bytes(&value.to_le_bytes());
    }

    pub(super) fn finish(self) -> u64 {
        self.0
    }
}

/// Every colour in the palette and the active text and icon choices folded into one epoch:
/// a change to any of them rebuilds memoized subtrees, an unchanged look does not.
pub(super) fn palette_epoch(p: &Palette) -> u64 {
    let mut hash = Fnv::new();
    for color in [
        p.bg,
        p.card,
        p.raised,
        p.side,
        p.ink,
        p.body,
        p.soft,
        p.faint,
        p.line,
        p.mark,
        p.accent,
        p.logo_accent,
        p.ok,
        p.okbg,
        p.task_status,
        p.warn,
        p.warnbg,
        p.open,
        p.chip,
        p.sel,
        p.hit,
        p.shadow,
        p.scrim,
        p.button_fill,
        p.button_ink,
        p.switch_on,
        p.switch_knob,
        p.button_border,
        p.danger,
        p.danger_border,
        p.button_hover,
        p.button_pressed,
        p.button_primary_hover,
        p.button_primary_pressed,
        p.segment_on,
        p.field_line,
    ]
    .into_iter()
    .chain(p.people)
    {
        for part in [color.r, color.g, color.b, color.a] {
            hash.value(u64::from(part.to_bits()));
        }
    }
    hash.value(u64::from(p.link.is_some()));
    if let Some(link) = p.link {
        for part in [link.r, link.g, link.b, link.a] {
            hash.value(u64::from(part.to_bits()));
        }
    }
    let (font, size_tenths, line_height_tenths) = super::roles::text_prefs();
    let (corners, row_height) = super::kit::tokens::shape_prefs();
    for choice in [
        font as u64,
        u64::from(size_tenths),
        u64::from(line_height_tenths),
        active_title_font() as u64,
        super::icons::active_icon_weight() as u64,
        u64::from(corners),
        row_height as u64,
    ] {
        hash.value(choice);
    }
    hash.finish()
}

#[derive(Clone, Copy)]
struct TextTokens {
    primary: Color,
    body: Color,
    secondary: Color,
    tertiary: Color,
}

#[derive(Clone, Copy)]
struct SurfaceTokens {
    fill: Color,
    text: TextTokens,
    quiet_fill: Color,
    selected_fill: Color,
    border_subtle: Color,
    focus_ring: Color,
    link: Option<Color>,
    open_status: Color,
    warning: Color,
    danger: Color,
    /// The done colour on this surface. `None` uses the page's.
    positive: Option<Color>,
}

struct MeaningTokens {
    page: SurfaceTokens,
    sidebar: SurfaceTokens,
    page_inset: Color,
    surface: Color,
    floating_surface: Color,
    border_strong: Color,
    mark: Color,
    accent_solid: Color,
    accent_on: Color,
    accent_hover_overlay: Color,
    accent_pressed_overlay: Color,
    positive: Color,
    positive_fill: Color,
    task_status: Color,
    switch_track: Color,
    switch_knob: Color,
    warning_fill: Color,
    danger_outline: Color,
    quiet_hover_overlay: Color,
    quiet_pressed_overlay: Color,
    search_highlight: Color,
    shadow: Color,
    scrim: Color,
    segment_on: Color,
    field_line: Color,
    people: [Color; 6],
}

/// The dark selected-segment fill: lighter than every preset's chip track.
const SEGMENT_ON_DARK: &str = "#5f6459";
/// The dark field edge: clears the card fill and every preset's chip by 1.8:1 or more.
const FIELD_LINE_DARK: &str = "#6a7061";

mod classic {
    use super::{MeaningTokens, SurfaceTokens, TextTokens, hex};

    const GREY_0: &str = "#ffffff";
    const GREY_10: &str = "#fcfbf8";
    const GREY_50: &str = "#f3f2ed";
    const GREY_75: &str = "#efede7";
    const GREY_100: &str = "#eceae4";
    const GREY_125: &str = "#e9e7e1";
    const GREY_150: &str = "#e6e3db";
    const GREY_200: &str = "#dcd9d2";
    const GREY_225: &str = "#d6d3cc";
    const GREY_300: &str = "#bcb9b0";
    const GREY_350: &str = "#b0ada4";
    const GREY_400: &str = "#95928a";
    const GREY_500: &str = "#77746d";
    const GREY_550: &str = "#6b6861";
    const GREY_600: &str = "#5d5b55";
    const GREY_700: &str = "#3e3d39";
    const GREY_800: &str = "#302f2c";
    const GREY_810: &str = "#2f2f2c";
    const GREY_825: &str = "#2a2a28";
    const GREY_830: &str = "#2a2a27";
    const GREY_850: &str = "#242422";
    const GREY_900: &str = "#1e1e1c";
    const GREY_925: &str = "#1a1a18";
    const GREY_950: &str = "#141413";
    const SLATE_900: &str = "#1f2328";

    const CORAL_400: &str = "#ee8566";
    const CORAL_700: &str = "#b8452a";
    const GREEN_50: &str = "#e4f3eb";
    const GREEN_400: &str = "#69c995";
    const GREEN_700: &str = "#1d7a4c";
    const GREEN_900: &str = "#1b2c22";
    const GREEN_950: &str = "#12251a";
    const AMBER_50: &str = "#fcf0dc";
    const AMBER_100: &str = "#fff3c4";
    const AMBER_400: &str = "#e3aa55";
    const AMBER_700: &str = "#9a5800";
    const AMBER_900: &str = "#363019";
    const AMBER_950: &str = "#33281a";
    const RED_100: &str = "#efc5c5";
    const RED_300: &str = "#f29b99";
    const RED_700: &str = "#a92b30";
    const RED_800: &str = "#704345";
    const VIOLET_400: &str = "#b49ee3";
    const VIOLET_700: &str = "#6a4ea3";

    const BLACK_08: &str = "#00000008";
    const BLACK_14: &str = "#00000014";
    const BLACK_29: &str = "#00000029";
    const BLACK_66: &str = "#00000066";
    const BLACK_B3: &str = "#000000b3";
    const WHITE_0F: &str = "#ffffff0f";
    const WHITE_14: &str = "#ffffff14";
    const WHITE_1F: &str = "#ffffff1f";
    const WHITE_24: &str = "#ffffff24";
    const GREY_900_1F: &str = "#1e1e1c1f";
    const GREY_900_73: &str = "#1e1e1c73";

    const PERSON_LIGHT: [&str; 6] = [
        "#4f661f", "#8a5600", "#1e6285", "#823e68", "#166b5e", "#874a34",
    ];
    const PERSON_DARK: [&str; 6] = [
        "#a7c85e", "#e2a94c", "#70b6dc", "#d993be", "#66c2b0", "#e09a7d",
    ];

    pub(super) fn meaning(dark: bool) -> MeaningTokens {
        let pick = |light, night| hex(if dark { night } else { light });
        let people = if dark { PERSON_DARK } else { PERSON_LIGHT }.map(hex);
        let accent = pick(CORAL_700, CORAL_400);
        let positive = pick(GREEN_700, GREEN_400);
        let page = SurfaceTokens {
            fill: pick(GREY_10, GREY_925),
            text: TextTokens {
                primary: pick(GREY_900, GREY_125),
                body: pick(GREY_700, GREY_225),
                secondary: pick(GREY_600, GREY_300),
                tertiary: pick(GREY_550, GREY_350),
            },
            quiet_fill: pick(GREY_75, GREY_830),
            selected_fill: pick(GREY_100, GREY_810),
            border_subtle: pick(GREY_150, GREY_800),
            focus_ring: accent,
            link: None,
            open_status: pick(VIOLET_700, VIOLET_400),
            warning: pick(AMBER_700, AMBER_400),
            danger: pick(RED_700, RED_300),
            positive: None,
        };
        let inset = pick(GREY_50, GREY_950);
        MeaningTokens {
            page,
            sidebar: SurfaceTokens {
                fill: inset,
                ..page
            },
            page_inset: inset,
            surface: pick(GREY_0, GREY_850),
            floating_surface: pick(GREY_0, GREY_825),
            border_strong: pick(GREY_200, GREY_800),
            mark: pick(GREY_400, GREY_500),
            accent_solid: accent,
            accent_on: pick(GREY_0, SLATE_900),
            accent_hover_overlay: pick(BLACK_14, WHITE_14),
            accent_pressed_overlay: pick(BLACK_29, WHITE_24),
            positive,
            positive_fill: pick(GREEN_50, GREEN_900),
            task_status: pick("#005b65", "#83d2d8"),
            switch_track: positive,
            switch_knob: pick(GREY_0, GREEN_950),
            warning_fill: pick(AMBER_50, AMBER_950),
            danger_outline: pick(RED_100, RED_800),
            quiet_hover_overlay: pick(BLACK_08, WHITE_0F),
            quiet_pressed_overlay: pick(BLACK_14, WHITE_1F),
            search_highlight: pick(AMBER_100, AMBER_900),
            shadow: pick(GREY_900_1F, BLACK_66),
            scrim: pick(GREY_900_73, BLACK_B3),
            segment_on: pick(GREY_0, super::SEGMENT_ON_DARK),
            field_line: pick(GREY_200, super::FIELD_LINE_DARK),
            people,
        }
    }
}

#[cfg(test)]
type PresetConstructor = fn(bool) -> MeaningTokens;

#[cfg(test)]
const PRESETS: [(&str, PresetConstructor); 3] =
    [("Olive", olive), ("Lime", lime), ("Rose Clay", rose_clay)];

const OLIVE_CHARCOAL_BG: &str = "#1b1d17";
const OLIVE_CHARCOAL_CARD: &str = "#2b2e25";
const OLIVE_CHARCOAL_RAISED: &str = "#32352c";
const OLIVE_CHARCOAL_SIDE: &str = "#252820";
const OLIVE_CHARCOAL_LINE: &str = "#3f4337";

fn olive(dark: bool) -> MeaningTokens {
    let mut tokens = olive_base(dark);
    if dark {
        tokens.page.text.primary = hex("#f0f2ea");
        tokens.page.text.body = hex("#e0e2d6");
        tokens.page.text.secondary = hex("#b7baab");
    }
    tokens
}

fn olive_base(dark: bool) -> MeaningTokens {
    let pick = |light, night| hex(if dark { night } else { light });
    let base = classic::meaning(dark);
    let accent = pick("#55682a", "#b7ce64");
    let ink_on_accent = pick("#ffffff", "#141a08");
    let page = SurfaceTokens {
        fill: pick("#f5f0e6", OLIVE_CHARCOAL_BG),
        text: TextTokens {
            primary: pick("#1f2118", "#eef0e6"),
            body: pick("#3b3d31", "#d3d7c6"),
            secondary: pick("#4f5143", "#b3b8a2"),
            tertiary: pick("#5f6152", "#a7a890"),
        },
        quiet_fill: pick("#ece4d3", "#353930"),
        selected_fill: pick("#e9e1cf", "#3a3d32"),
        border_subtle: pick("#e2d9c6", OLIVE_CHARCOAL_LINE),
        focus_ring: accent,
        link: Some(pick("#55682a", "#b8cf6c")),
        warning: pick("#8f5200", "#e8b25e"),
        danger: pick("#b42318", "#f4a19a"),
        ..base.page
    };
    let sidebar = if dark {
        SurfaceTokens {
            fill: hex(OLIVE_CHARCOAL_SIDE),
            quiet_fill: hex("#353930"),
            selected_fill: hex(OLIVE_CHARCOAL_RAISED),
            ..page
        }
    } else {
        // The sidebar has a dark fill even when the page is light.
        let link = hex("#b8cf6c");
        SurfaceTokens {
            fill: hex("#2f3a28"),
            text: TextTokens {
                primary: hex("#f3f1e8"),
                body: hex("#e6e8da"),
                secondary: hex("#d9dccb"),
                tertiary: hex("#c3c8b0"),
            },
            quiet_fill: hex("#3b4732"),
            selected_fill: hex("#45533b"),
            border_subtle: hex("#3d4a35"),
            focus_ring: link,
            link: Some(link),
            open_status: hex("#b49ee3"),
            warning: hex("#e8b25e"),
            danger: hex("#f4a19a"),
            positive: Some(hex("#7f9a3c")),
        }
    };
    MeaningTokens {
        page,
        sidebar,
        page_inset: page.quiet_fill,
        surface: pick("#fffdf8", OLIVE_CHARCOAL_CARD),
        floating_surface: pick("#fffdf8", OLIVE_CHARCOAL_RAISED),
        border_strong: pick("#d8ceb9", OLIVE_CHARCOAL_LINE),
        mark: pick("#8d8b79", "#6d7360"),
        accent_solid: accent,
        accent_on: ink_on_accent,
        positive: pick("#2e7a1f", "#8fd37a"),
        switch_track: accent,
        switch_knob: ink_on_accent,
        warning_fill: pick("#f8ead2", "#2e2414"),
        shadow: pick("#2f3a281f", "#00000066"),
        scrim: pick("#1f211873", "#000000b3"),
        segment_on: pick("#fffdf8", SEGMENT_ON_DARK),
        field_line: pick("#d8ceb9", FIELD_LINE_DARK),
        ..base
    }
}

fn lime(dark: bool) -> MeaningTokens {
    let pick = |light, night| hex(if dark { night } else { light });
    let base = classic::meaning(dark);
    let accent = hex("#c8f53a");
    let link = pick("#3f6212", "#c8f53a");
    let page = SurfaceTokens {
        fill: pick("#fbfcf7", "#0e0f0d"),
        text: TextTokens {
            primary: pick("#14160f", "#f1f3ec"),
            body: pick("#33372a", "#cdd1c4"),
            secondary: pick("#4a4e40", "#adb2a3"),
            tertiary: pick("#5c604f", "#999f8f"),
        },
        quiet_fill: pick("#eef1e4", "#1f221c"),
        selected_fill: pick("#e6eadb", "#23261f"),
        border_subtle: pick("#e1e5d6", "#2a2d26"),
        focus_ring: link,
        link: Some(link),
        warning: pick("#8f5200", "#f2b75b"),
        danger: pick("#b42318", "#ff9a95"),
        ..base.page
    };
    MeaningTokens {
        page,
        sidebar: SurfaceTokens {
            fill: pick("#f1f3ea", "#0a0b09"),
            ..page
        },
        page_inset: page.quiet_fill,
        surface: pick("#ffffff", "#171915"),
        floating_surface: pick("#ffffff", "#1d1f1a"),
        border_strong: pick("#d6dbc8", "#2a2d26"),
        mark: pick("#9da38f", "#62675a"),
        accent_solid: accent,
        accent_on: hex("#11140a"),
        positive: link,
        switch_track: pick("#14160f", "#c8f53a"),
        switch_knob: pick("#ffffff", "#11140a"),
        warning_fill: pick("#f8ead2", "#2e2414"),
        shadow: pick("#14160f1f", "#00000066"),
        scrim: pick("#14160f73", "#000000b3"),
        segment_on: pick("#ffffff", SEGMENT_ON_DARK),
        field_line: pick("#d6dbc8", FIELD_LINE_DARK),
        ..base
    }
}

fn rose_clay(dark: bool) -> MeaningTokens {
    let pick = |light, night| hex(if dark { night } else { light });
    let base = classic::meaning(dark);
    let accent = pick("#a3244f", "#f07aa0");
    let ink_on_accent = pick("#ffffff", "#1f0a12");
    let page = SurfaceTokens {
        fill: pick("#fbf4f2", "#1a1214"),
        text: TextTokens {
            primary: pick("#2a1719", "#f6ecee"),
            body: pick("#4a3235", "#dccdd0"),
            secondary: pick("#5d4447", "#bfaeb2"),
            tertiary: pick("#6c5356", "#ab9a9e"),
        },
        quiet_fill: pick("#f3e3df", "#2a1f22"),
        selected_fill: pick("#eedad5", "#33262a"),
        border_subtle: pick("#ecd8d3", "#3a2b2e"),
        focus_ring: accent,
        link: Some(pick("#a3244f", "#f48fb0")),
        warning: pick("#8f5200", "#e8b25e"),
        danger: pick("#b42318", "#ff9a95"),
        ..base.page
    };
    MeaningTokens {
        page,
        sidebar: SurfaceTokens {
            fill: pick("#f4e6e2", "#140d0f"),
            ..page
        },
        page_inset: page.quiet_fill,
        surface: pick("#fffbfa", "#231a1c"),
        floating_surface: pick("#fffbfa", "#2b2023"),
        border_strong: pick("#e5cfc9", "#3a2b2e"),
        mark: pick("#a8908f", "#76666a"),
        accent_solid: accent,
        accent_on: ink_on_accent,
        positive: pick("#17773f", "#7fd6a4"),
        switch_track: accent,
        switch_knob: ink_on_accent,
        warning_fill: pick("#f8ead2", "#2e2414"),
        shadow: pick("#2a17191f", "#00000066"),
        scrim: pick("#2a171973", "#000000b3"),
        segment_on: pick("#fffbfa", SEGMENT_ON_DARK),
        field_line: pick("#e5cfc9", FIELD_LINE_DARK),
        ..base
    }
}

struct BenchmarkColors {
    bg: &'static str,
    card: &'static str,
    raised: &'static str,
    side: &'static str,
    ink: &'static str,
    body: &'static str,
    soft: &'static str,
    faint: &'static str,
    line: &'static str,
    accent: &'static str,
    chip: &'static str,
    sel: &'static str,
    sidesel: &'static str,
    sideline: &'static str,
}

fn light_benchmark_theme(c: BenchmarkColors) -> MeaningTokens {
    let base = olive_base(false);
    let accent = hex(c.accent);
    let white = hex("#ffffff");
    let page = SurfaceTokens {
        fill: hex(c.bg),
        text: TextTokens {
            primary: hex(c.ink),
            body: hex(c.body),
            secondary: hex(c.soft),
            tertiary: hex(c.faint),
        },
        quiet_fill: hex(c.chip),
        selected_fill: hex(c.sel),
        border_subtle: hex(c.line),
        focus_ring: accent,
        link: Some(accent),
        warning: hex("#8f5200"),
        ..base.page
    };
    let sidebar = SurfaceTokens {
        fill: hex(c.side),
        text: TextTokens {
            primary: hex(c.ink),
            body: hex(c.body),
            secondary: hex(c.soft),
            tertiary: hex(c.soft),
        },
        quiet_fill: hex(c.side),
        selected_fill: hex(c.sidesel),
        border_subtle: hex(c.sideline),
        focus_ring: accent,
        link: Some(accent),
        ..page
    };
    MeaningTokens {
        page,
        sidebar,
        page_inset: page.quiet_fill,
        surface: hex(c.card),
        floating_surface: hex(c.card),
        border_strong: page.border_subtle,
        accent_solid: accent,
        accent_on: white,
        switch_track: accent,
        switch_knob: white,
        segment_on: hex(c.card),
        field_line: page.border_subtle,
        ..base
    }
}

fn dark_benchmark_theme(c: BenchmarkColors) -> MeaningTokens {
    let base = olive_base(true);
    let accent = hex(c.accent);
    let ink_on_accent = hex("#14180d");
    let line = hex(c.line);
    let page = SurfaceTokens {
        fill: hex(c.bg),
        text: TextTokens {
            primary: hex(c.ink),
            body: hex(c.body),
            secondary: hex(c.soft),
            tertiary: hex(c.faint),
        },
        quiet_fill: hex(c.chip),
        selected_fill: hex(c.sidesel),
        border_subtle: line,
        focus_ring: accent,
        link: Some(accent),
        warning: hex("#e8b25e"),
        ..base.page
    };
    let sidebar = SurfaceTokens {
        fill: hex(c.side),
        quiet_fill: hex(c.chip),
        selected_fill: hex(c.sidesel),
        border_subtle: hex(c.sideline),
        ..page
    };
    MeaningTokens {
        page,
        sidebar,
        page_inset: page.quiet_fill,
        surface: hex(c.card),
        floating_surface: hex(c.raised),
        border_strong: line,
        accent_solid: accent,
        accent_on: ink_on_accent,
        switch_track: accent,
        switch_knob: ink_on_accent,
        shadow: hex("#00000073"),
        ..base
    }
}

fn olive_soft() -> MeaningTokens {
    light_benchmark_theme(BenchmarkColors {
        bg: "#f6f2e8",
        card: "#fffefb",
        raised: "#fffefb",
        side: "#ebe5d3",
        ink: "#1f2118",
        body: "#2b2d22",
        soft: "#4f5143",
        faint: "#5f6152",
        line: "#ddd4bf",
        accent: "#55682a",
        chip: "#ece6d4",
        sel: "#e2dac3",
        sidesel: "#ddd5bd",
        sideline: "#d9d0b9",
    })
}

fn sage() -> MeaningTokens {
    light_benchmark_theme(BenchmarkColors {
        bg: "#f5f4ea",
        card: "#ffffff",
        raised: "#ffffff",
        side: "#e1e8d0",
        ink: "#1c2016",
        body: "#292d22",
        soft: "#4b5042",
        faint: "#5b6051",
        line: "#dcdfcc",
        accent: "#4a6320",
        chip: "#eaeedd",
        sel: "#e3e9d3",
        sidesel: "#d1dbb9",
        sideline: "#cfd8bb",
    })
}

fn olive_layers() -> MeaningTokens {
    dark_benchmark_theme(BenchmarkColors {
        bg: "#12150e",
        card: "#272f1f",
        raised: "#2e3724",
        side: "#20281a",
        ink: "#f0f2e8",
        body: "#e0e3d3",
        soft: "#b8bda7",
        faint: "#a3a992",
        line: "#38422d",
        accent: "#b4cc62",
        chip: "#2f3825",
        sel: "#2d3823",
        sidesel: "#2d3823",
        sideline: "#303a26",
    })
}

fn charcoal() -> MeaningTokens {
    dark_benchmark_theme(BenchmarkColors {
        bg: "#181916",
        card: "#2d2f29",
        raised: "#34362e",
        side: "#282a24",
        ink: "#f1f2ec",
        body: "#e1e2da",
        soft: "#b6b9ab",
        faint: "#a2a597",
        line: "#3d3f37",
        accent: "#b9d067",
        chip: "#363830",
        sel: "#34362f",
        sidesel: "#34362f",
        sideline: "#32342d",
    })
}

fn light_tokens_for(theme: LightTheme) -> MeaningTokens {
    match theme {
        LightTheme::Olive => olive(false),
        LightTheme::OliveSoft => olive_soft(),
        LightTheme::Sage => sage(),
        LightTheme::Lime => lime(false),
        LightTheme::Rose => rose_clay(false),
    }
}

fn dark_tokens_for(theme: DarkTheme) -> MeaningTokens {
    match theme {
        DarkTheme::OliveCharcoal => olive(true),
        DarkTheme::OliveLayers => olive_layers(),
        DarkTheme::Charcoal => charcoal(),
        DarkTheme::Lime => lime(true),
        DarkTheme::Rose => rose_clay(true),
    }
}

fn tokens_for(dark: bool, light_theme: LightTheme, dark_theme: DarkTheme) -> MeaningTokens {
    if dark {
        dark_tokens_for(dark_theme)
    } else {
        light_tokens_for(light_theme)
    }
}

pub fn palette(dark: bool) -> Palette {
    palette_for(dark, LightTheme::default(), DarkTheme::default())
}

pub fn palette_for(dark: bool, light_theme: LightTheme, dark_theme: DarkTheme) -> Palette {
    component_palette(&tokens_for(dark, light_theme, dark_theme))
}

#[cfg(test)]
pub fn sidebar_palette(dark: bool, page: Palette) -> Palette {
    sidebar_palette_for(dark, LightTheme::default(), DarkTheme::default(), page)
}

pub fn sidebar_palette_for(
    dark: bool,
    light_theme: LightTheme,
    dark_theme: DarkTheme,
    page: Palette,
) -> Palette {
    component_sidebar_palette(tokens_for(dark, light_theme, dark_theme).sidebar, page)
}

fn component_sidebar_palette(sidebar: SurfaceTokens, page: Palette) -> Palette {
    Palette {
        side: sidebar.fill,
        ink: sidebar.text.primary,
        body: sidebar.text.body,
        soft: sidebar.text.secondary,
        faint: sidebar.text.tertiary,
        line: sidebar.border_subtle,
        logo_accent: sidebar.focus_ring,
        warn: sidebar.warning,
        danger: sidebar.danger,
        chip: sidebar.quiet_fill,
        sel: sidebar.selected_fill,
        ok: sidebar.positive.unwrap_or(page.ok),
        ..page
    }
}

pub const MIN_READABLE_ACCENT_CONTRAST: f32 = 4.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ColourGroup {
    Page,
    Text,
    Accent,
    Sidebar,
    Status,
}

impl ColourGroup {
    pub fn title(self) -> &'static str {
        match self {
            Self::Page => "Page",
            Self::Text => "Text",
            Self::Accent => "Accent",
            Self::Sidebar => "Sidebar",
            Self::Status => "Status",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ColourToken {
    Bg,
    Card,
    Raised,
    Chip,
    Sel,
    Line,
    Ink,
    Body,
    Soft,
    Faint,
    Accent,
    ButtonInk,
    Link,
    SideBg,
    SideInk,
    SideSoft,
    SideSel,
    Ok,
    Warn,
    Danger,
}

const TOKEN_INFO: [(ColourToken, &str, &str); 20] = [
    (ColourToken::Bg, "page_bg", "Background"),
    (ColourToken::Card, "page_card", "Cards"),
    (ColourToken::Raised, "page_raised", "Menus and panels"),
    (ColourToken::Chip, "page_chip", "Buttons and tags"),
    (ColourToken::Sel, "page_sel", "Selected row"),
    (ColourToken::Line, "page_line", "Lines"),
    (ColourToken::Ink, "text_ink", "Headings"),
    (ColourToken::Body, "text_body", "Note text"),
    (ColourToken::Soft, "text_soft", "Secondary"),
    (ColourToken::Faint, "text_faint", "Faint"),
    (ColourToken::Accent, "accent", "Accent"),
    (ColourToken::ButtonInk, "accent_ink", "Text on accent"),
    (ColourToken::Link, "link", "Links"),
    (ColourToken::SideBg, "side_bg", "Background"),
    (ColourToken::SideInk, "side_ink", "Text"),
    (ColourToken::SideSoft, "side_soft", "Secondary"),
    (ColourToken::SideSel, "side_sel", "Selected row"),
    (ColourToken::Ok, "ok", "Done"),
    (ColourToken::Warn, "warn", "Warning"),
    (ColourToken::Danger, "danger", "Error"),
];

impl ColourToken {
    pub const ALL: [Self; 20] = [
        Self::Bg,
        Self::Card,
        Self::Raised,
        Self::Chip,
        Self::Sel,
        Self::Line,
        Self::Ink,
        Self::Body,
        Self::Soft,
        Self::Faint,
        Self::Accent,
        Self::ButtonInk,
        Self::Link,
        Self::SideBg,
        Self::SideInk,
        Self::SideSoft,
        Self::SideSel,
        Self::Ok,
        Self::Warn,
        Self::Danger,
    ];

    pub fn id(self) -> &'static str {
        TOKEN_INFO
            .iter()
            .find(|(t, _, _)| *t == self)
            .map(|(_, id, _)| *id)
            .expect("every ColourToken has an id")
    }

    pub fn label(self) -> &'static str {
        TOKEN_INFO
            .iter()
            .find(|(t, _, _)| *t == self)
            .map(|(_, _, label)| *label)
            .expect("every ColourToken has a label")
    }

    pub fn picker_name(self) -> &'static str {
        match self {
            Self::Bg => "bg",
            Self::Card => "card",
            Self::Raised => "raised",
            Self::Chip => "chip",
            Self::Sel => "sel",
            Self::Line => "line",
            Self::Ink => "ink",
            Self::Body => "body",
            Self::Soft => "soft",
            Self::Faint => "faint",
            Self::Accent => "accent",
            Self::ButtonInk => "button_ink",
            Self::Link => "link",
            Self::SideBg => "side.bg",
            Self::SideInk => "side.ink",
            Self::SideSoft => "side.soft",
            Self::SideSel => "side.sel",
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Danger => "danger",
        }
    }

    pub fn group(self) -> ColourGroup {
        match self {
            Self::Bg | Self::Card | Self::Raised | Self::Chip | Self::Sel | Self::Line => {
                ColourGroup::Page
            }
            Self::Ink | Self::Body | Self::Soft | Self::Faint => ColourGroup::Text,
            Self::Accent | Self::ButtonInk | Self::Link => ColourGroup::Accent,
            Self::SideBg | Self::SideInk | Self::SideSoft | Self::SideSel => ColourGroup::Sidebar,
            Self::Ok | Self::Warn | Self::Danger => ColourGroup::Status,
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        TOKEN_INFO
            .iter()
            .find(|(_, key, _)| *key == id)
            .map(|(t, _, _)| *t)
    }
}

pub fn accent_color(rgb: [u8; 3]) -> Color {
    let linear = |channel| rune::color::srgb_decode(f32::from(channel) / 255.0);
    Color {
        r: linear(rgb[0]),
        g: linear(rgb[1]),
        b: linear(rgb[2]),
        a: 1.0,
    }
}

pub fn color_to_rgb(color: Color) -> [u8; 3] {
    let byte =
        |channel: f32| (rune::color::srgb_encode(channel).clamp(0.0, 1.0) * 255.0).round() as u8;
    [byte(color.r), byte(color.g), byte(color.b)]
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    Color {
        r: a.r * inv + b.r * t,
        g: a.g * inv + b.g * t,
        b: a.b * inv + b.b * t,
        a: 1.0,
    }
}

fn with_alpha(color: Color, a: f32) -> Color {
    Color { a, ..color }
}

fn readable_ink_for(fill: Color) -> Color {
    if contrast_ratio(Color::BLACK, fill) >= contrast_ratio(Color::WHITE, fill) {
        Color::BLACK
    } else {
        Color::WHITE
    }
}

pub fn contrast_ratio(a: Color, b: Color) -> f32 {
    let (hi, lo) = (
        a.luminance().max(b.luminance()),
        a.luminance().min(b.luminance()),
    );
    (hi + 0.05) / (lo + 0.05)
}

pub fn text_contrast_ratio(rgb: [u8; 3], page_bg: Color) -> f32 {
    contrast_ratio(accent_color(rgb), page_bg)
}

fn move_toward(rgb: [u8; 3], target: u8, t: f32) -> [u8; 3] {
    let step = |c: u8| (f32::from(c) + (f32::from(target) - f32::from(c)) * t).round() as u8;
    [step(rgb[0]), step(rgb[1]), step(rgb[2])]
}

fn search_readable(rgb: [u8; 3], target: u8, bg: Color, min_ratio: f32) -> Option<(f32, [u8; 3])> {
    if contrast_ratio(accent_color([target, target, target]), bg) < min_ratio {
        return None;
    }
    let mut lo = 0.0_f32;
    let mut hi = 1.0_f32;
    for _ in 0..24 {
        let mid = (lo + hi) * 0.5;
        let cand = move_toward(rgb, target, mid);
        if contrast_ratio(accent_color(cand), bg) >= min_ratio {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let best = move_toward(rgb, target, hi);
    if contrast_ratio(accent_color(best), bg) < min_ratio {
        return None;
    }
    let dist = (f32::from(best[0]) - f32::from(rgb[0])).powi(2)
        + (f32::from(best[1]) - f32::from(rgb[1])).powi(2)
        + (f32::from(best[2]) - f32::from(rgb[2])).powi(2);
    Some((dist, best))
}

/// The least contrast a small mark needs against what it sits on.
const MIN_MARKER_CONTRAST: f32 = 3.0;

pub(super) fn sidebar_marker(ink: Color, selected: bool, p: Palette) -> Color {
    let rgb = color_to_rgb(ink);
    let fill = if selected { p.sel } else { p.side };
    let normal = nearest_readable_rgb(rgb, fill, MIN_MARKER_CONTRAST).map_or(ink, accent_color);
    if selected || contrast_ratio(normal, p.chip) >= MIN_MARKER_CONTRAST {
        return normal;
    }
    [0, 255]
        .into_iter()
        .filter_map(|target| search_readable(rgb, target, p.chip, MIN_MARKER_CONTRAST))
        .filter(|(_, candidate)| text_contrast_ratio(*candidate, fill) >= MIN_MARKER_CONTRAST)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(normal, |(_, candidate)| accent_color(candidate))
}

pub fn nearest_readable_rgb(rgb: [u8; 3], bg: Color, min_ratio: f32) -> Option<[u8; 3]> {
    if contrast_ratio(accent_color(rgb), bg) >= min_ratio {
        return Some(rgb);
    }
    match (
        search_readable(rgb, 0, bg, min_ratio),
        search_readable(rgb, 255, bg, min_ratio),
    ) {
        (Some((da, a)), Some((db, b))) => Some(if da <= db { a } else { b }),
        (Some((_, a)), None) => Some(a),
        (None, Some((_, b))) => Some(b),
        (None, None) => None,
    }
}

pub fn base_accent_rgb(dark: bool, light_theme: LightTheme, dark_theme: DarkTheme) -> [u8; 3] {
    color_to_rgb(palette_for(dark, light_theme, dark_theme).accent)
}

pub fn token_rgb(token: ColourToken, page: Palette, sidebar: Palette) -> [u8; 3] {
    let color = match token {
        ColourToken::Bg => page.bg,
        ColourToken::Card => page.card,
        ColourToken::Raised => page.raised,
        ColourToken::Chip => page.chip,
        ColourToken::Sel => page.sel,
        ColourToken::Line => page.line,
        ColourToken::Ink => page.ink,
        ColourToken::Body => page.body,
        ColourToken::Soft => page.soft,
        ColourToken::Faint => page.faint,
        ColourToken::Accent => page.accent,
        ColourToken::ButtonInk => page.button_ink,
        ColourToken::Link => page.link.unwrap_or(page.ink),
        ColourToken::SideBg => sidebar.side,
        ColourToken::SideInk => sidebar.ink,
        ColourToken::SideSoft => sidebar.soft,
        ColourToken::SideSel => sidebar.sel,
        ColourToken::Ok => page.ok,
        ColourToken::Warn => page.warn,
        ColourToken::Danger => page.danger,
    };
    color_to_rgb(color)
}

fn apply_colour_overrides(
    tokens: &mut MeaningTokens,
    accent: Option<[u8; 3]>,
    overrides: &std::collections::BTreeMap<String, [u8; 3]>,
) {
    let has_known = overrides
        .keys()
        .any(|id| ColourToken::from_id(id).is_some());
    if accent.is_none() && !has_known {
        return;
    }
    let old_surface = tokens.surface;
    let old_floating = tokens.floating_surface;
    let old_segment_on = tokens.segment_on;
    let old_quiet_fill = tokens.page.quiet_fill;
    let old_page_inset = tokens.page_inset;
    let old_border_subtle = tokens.page.border_subtle;
    let old_border_strong = tokens.border_strong;
    let old_field_line = tokens.field_line;
    let old_shadow = tokens.shadow;
    let old_scrim = tokens.scrim;
    let color_for = |token: ColourToken| overrides.get(token.id()).copied().map(accent_color);

    if let Some(c) = color_for(ColourToken::Bg) {
        tokens.page.fill = c;
    }
    if let Some(c) = color_for(ColourToken::Card) {
        tokens.surface = c;
        if old_floating == old_surface {
            tokens.floating_surface = c;
        }
        if old_segment_on == old_surface {
            tokens.segment_on = c;
        }
    }
    if let Some(c) = color_for(ColourToken::Raised) {
        tokens.floating_surface = c;
    }
    if let Some(c) = color_for(ColourToken::Chip) {
        tokens.page.quiet_fill = c;
        if old_page_inset == old_quiet_fill {
            tokens.page_inset = c;
        }
    }
    if let Some(c) = color_for(ColourToken::Sel) {
        tokens.page.selected_fill = c;
    }
    if let Some(c) = color_for(ColourToken::Line) {
        tokens.page.border_subtle = c;
        let strong = if old_border_strong == old_border_subtle {
            c
        } else {
            mix(c, tokens.page.text.primary, 0.14)
        };
        tokens.border_strong = strong;
        if old_field_line == old_border_strong {
            tokens.field_line = strong;
        }
    }
    if let Some(c) = color_for(ColourToken::Ink) {
        tokens.page.text.primary = c;
        if old_shadow.r > 0.0 || old_shadow.g > 0.0 || old_shadow.b > 0.0 {
            tokens.shadow = with_alpha(c, old_shadow.a);
        }
        if old_scrim.r > 0.0 || old_scrim.g > 0.0 || old_scrim.b > 0.0 {
            tokens.scrim = with_alpha(c, old_scrim.a);
        }
    }
    if let Some(c) = color_for(ColourToken::Body) {
        tokens.page.text.body = c;
    }
    if let Some(c) = color_for(ColourToken::Soft) {
        tokens.page.text.secondary = c;
        tokens.mark = mix(c, tokens.page.fill, 0.45);
    }
    if let Some(c) = color_for(ColourToken::Faint) {
        tokens.page.text.tertiary = c;
    }
    if let Some(rgb) = accent {
        let c = accent_color(rgb);
        let ink = readable_ink_for(c);
        tokens.page.focus_ring = c;
        tokens.sidebar.focus_ring = c;
        tokens.page.link = tokens.page.link.map(|_| c);
        tokens.accent_solid = c;
        tokens.accent_on = ink;
        tokens.switch_track = c;
        tokens.switch_knob = ink;
        let (hover, pressed) = if ink == Color::BLACK {
            (
                with_alpha(Color::BLACK, 0.08),
                with_alpha(Color::BLACK, 0.16),
            )
        } else {
            (
                with_alpha(Color::WHITE, 0.08),
                with_alpha(Color::WHITE, 0.14),
            )
        };
        tokens.accent_hover_overlay = hover;
        tokens.accent_pressed_overlay = pressed;
    }
    if let Some(c) = color_for(ColourToken::ButtonInk) {
        tokens.accent_on = c;
        tokens.switch_knob = c;
    }
    if let Some(c) = color_for(ColourToken::Link) {
        tokens.page.link = Some(c);
    }
    if let Some(c) = color_for(ColourToken::SideBg) {
        tokens.sidebar.fill = c;
        tokens.sidebar.quiet_fill = mix(c, tokens.sidebar.text.primary, 0.08);
        tokens.sidebar.border_subtle = mix(c, tokens.sidebar.text.primary, 0.12);
        tokens.sidebar.positive = tokens.sidebar.positive.map(|marker| {
            nearest_readable_rgb(color_to_rgb(marker), c, MIN_MARKER_CONTRAST)
                .map_or(marker, accent_color)
        });
    }
    if let Some(c) = color_for(ColourToken::SideInk) {
        tokens.sidebar.text.primary = c;
        tokens.sidebar.text.body = mix(c, tokens.sidebar.fill, 0.12);
    }
    if let Some(c) = color_for(ColourToken::SideSoft) {
        tokens.sidebar.text.secondary = c;
        tokens.sidebar.text.tertiary = mix(c, tokens.sidebar.fill, 0.22);
    }
    if let Some(c) = color_for(ColourToken::SideSel) {
        tokens.sidebar.selected_fill = c;
    }
    if let Some(c) = color_for(ColourToken::Ok) {
        tokens.positive = c;
        tokens.sidebar.positive = None;
        tokens.positive_fill = mix(tokens.page.fill, c, 0.14);
    }
    if let Some(c) = color_for(ColourToken::Warn) {
        tokens.page.warning = c;
        tokens.sidebar.warning = c;
        tokens.warning_fill = mix(tokens.page.fill, c, 0.14);
    }
    if let Some(c) = color_for(ColourToken::Danger) {
        tokens.page.danger = c;
        tokens.sidebar.danger = c;
        tokens.danger_outline = mix(tokens.page.fill, c, 0.28);
    }
}

pub fn palette_for_overrides(
    dark: bool,
    light_theme: LightTheme,
    dark_theme: DarkTheme,
    custom_accent: Option<[u8; 3]>,
    overrides: &std::collections::BTreeMap<String, [u8; 3]>,
) -> Palette {
    let mut tokens = tokens_for(dark, light_theme, dark_theme);
    apply_colour_overrides(&mut tokens, custom_accent, overrides);
    component_palette(&tokens)
}

pub fn sidebar_palette_for_overrides(
    dark: bool,
    light_theme: LightTheme,
    dark_theme: DarkTheme,
    custom_accent: Option<[u8; 3]>,
    overrides: &std::collections::BTreeMap<String, [u8; 3]>,
    page: Palette,
) -> Palette {
    let mut tokens = tokens_for(dark, light_theme, dark_theme);
    apply_colour_overrides(&mut tokens, custom_accent, overrides);
    component_sidebar_palette(tokens.sidebar, page)
}

pub fn parse_hex_accent(input: &str) -> Option<[u8; 3]> {
    let hex = input.trim().strip_prefix('#').unwrap_or(input.trim());
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some([r, g, b])
}

pub fn format_hex_accent(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

// Appearance and palette selection consume these palettes in plan row 43.
#[cfg(test)]
pub(super) struct PresetPalettes {
    pub page: Palette,
    pub sidebar: Palette,
    pub logo_accent: LogoAccent,
}

// In-app and runtime icon drawing consume these tips in plan row 45.
#[cfg(test)]
pub(super) struct LogoAccent {
    pub page: Color,
    pub sidebar: Color,
    pub card: Color,
    pub tile: Color,
}

// Appearance controls and logo tips use the graphical contrast minimum in plan rows 43 and 45.
#[cfg(test)]
const MIN_ACCENT_CONTRAST: f32 = 3.0;

// Appearance and palette selection consume this lookup in plan row 43.
#[cfg(test)]
pub(super) fn preset_palettes(
    preset: ThemePreset,
    custom_accent: Option<[u8; 3]>,
    dark: bool,
) -> PresetPalettes {
    let constructor: PresetConstructor = match preset {
        ThemePreset::Olive => olive,
        ThemePreset::Custom => olive_base,
        ThemePreset::Lime => lime,
        ThemePreset::RoseClay => rose_clay,
    };
    let tokens = constructor(dark);

    let page = component_palette(&tokens);
    let sidebar = Palette {
        accent: tokens.sidebar.focus_ring,
        ..component_sidebar_palette(tokens.sidebar, page)
    };
    let (page, sidebar, tile_accent) = if preset == ThemePreset::Custom {
        let custom = custom_accent.map(|[r, g, b]| {
            let linear = |channel| rune::color::srgb_decode(f32::from(channel) / 255.0);
            Color {
                r: linear(r),
                g: linear(g),
                b: linear(b),
                a: 1.0,
            }
        });
        (
            custom_palette(page, custom, &[page.bg, page.card, page.raised]),
            custom_palette(sidebar, custom, &[sidebar.side]),
            custom,
        )
    } else {
        (page, sidebar, None)
    };

    // The runtime logo uses the same face as the centred tile artwork.
    let tile = hex("#1e1e1c");
    let dark_tokens = constructor(true);
    let logo = |fill, focus| {
        readable_accent(
            [
                focus,
                tokens.accent_solid,
                dark_tokens.accent_solid,
                hex("#b27b1e"),
            ],
            &[fill],
        )
    };
    PresetPalettes {
        page,
        sidebar,
        logo_accent: LogoAccent {
            page: logo(page.bg, page.accent),
            sidebar: logo(sidebar.side, sidebar.accent),
            card: logo(page.card, page.accent),
            tile: logo(tile, tile_accent.unwrap_or(dark_tokens.page.focus_ring)),
        },
    }
}

// Appearance uses separate page and sidebar control accents in plan row 43.
#[cfg(test)]
fn custom_palette(palette: Palette, custom: Option<Color>, fills: &[Color]) -> Palette {
    let accent = readable_accent(custom.into_iter().chain([palette.accent]), fills);
    let ink = if ratio(Color::BLACK, accent) >= ratio(Color::WHITE, accent) {
        Color::BLACK
    } else {
        Color::WHITE
    };
    Palette {
        accent,
        logo_accent: accent,
        button_fill: accent,
        button_ink: ink,
        switch_on: accent,
        switch_knob: ink,
        ..palette
    }
}

// Appearance and logo drawing check every candidate in plan rows 43 and 45.
#[cfg(test)]
fn readable_accent(candidates: impl IntoIterator<Item = Color>, fills: &[Color]) -> Color {
    candidates
        .into_iter()
        .find(|&accent| {
            fills
                .iter()
                .all(|&fill| ratio(accent, fill) >= MIN_ACCENT_CONTRAST)
        })
        .expect("the preset fallback has sufficient contrast")
}

// Appearance accents and logo tips share this contrast calculation in plan rows 43 and 45.
#[cfg(test)]
fn ratio(a: Color, b: Color) -> f32 {
    let (hi, lo) = (
        a.luminance().max(b.luminance()),
        a.luminance().min(b.luminance()),
    );
    (hi + 0.05) / (lo + 0.05)
}

#[cfg(test)]
pub(super) fn classic_palette(dark: bool) -> Palette {
    component_palette(&classic::meaning(dark))
}

fn component_palette(tokens: &MeaningTokens) -> Palette {
    let page = tokens.page;
    Palette {
        bg: page.fill,
        card: tokens.surface,
        raised: tokens.floating_surface,
        side: tokens.page_inset,
        ink: page.text.primary,
        body: page.text.body,
        soft: page.text.secondary,
        faint: page.text.tertiary,
        line: page.border_subtle,
        mark: tokens.mark,
        accent: page.focus_ring,
        logo_accent: page.focus_ring,
        link: page.link,
        ok: tokens.positive,
        okbg: tokens.positive_fill,
        task_status: tokens.task_status,
        warn: page.warning,
        warnbg: tokens.warning_fill,
        open: page.open_status,
        chip: page.quiet_fill,
        sel: page.selected_fill,
        hit: tokens.search_highlight,
        shadow: tokens.shadow,
        scrim: tokens.scrim,
        button_fill: tokens.accent_solid,
        button_ink: tokens.accent_on,
        switch_on: tokens.switch_track,
        switch_knob: tokens.switch_knob,
        button_border: tokens.border_strong,
        danger: page.danger,
        danger_border: tokens.danger_outline,
        button_hover: tokens.quiet_hover_overlay,
        button_pressed: tokens.quiet_pressed_overlay,
        button_primary_hover: tokens.accent_hover_overlay,
        button_primary_pressed: tokens.accent_pressed_overlay,
        segment_on: tokens.segment_on,
        field_line: tokens.field_line,
        people: tokens.people,
    }
}

/// Kit controls (text fields, the runner dropdown, Markdown) drawn from the same palette.
pub fn kit(p: &Palette) -> Kit {
    let mut kit = Kit::from_palette(PaletteSeed {
        bg: p.card,
        fg: p.ink,
        accent: p.accent,
    });
    let weight = super::icons::active_icon_weight();
    let glyph = |icon| super::icons::weighted(icon, weight);
    kit.glyph = rune_kit::Glyphs {
        check: glyph(&super::icons::CHECK),
        check_small: glyph(&super::icons::CHECK),
        chevron_down: glyph(&super::icons::CHEVRON_DOWN),
        chevron_up: glyph(&super::icons::CHEVRON_UP),
        caret_right: glyph(&super::icons::CHEVRON_RIGHT),
        triangle_down: glyph(&super::icons::CHEVRON_DOWN),
        triangle_right: glyph(&super::icons::CHEVRON_RIGHT),
        close: glyph(&super::icons::X),
        clear: glyph(&super::icons::X),
        copy: glyph(&super::icons::COPY),
        search: glyph(&super::icons::SEARCH),
        lock: glyph(&super::icons::LOCK),
        eye: glyph(&super::icons::EYE),
        eye_off: glyph(&super::icons::EYE_OFF),
        circle_x: glyph(&super::icons::CIRCLE_X),
        dash: glyph(&super::icons::DASH),
    };
    kit.c.bg_accent = p.switch_on;
    kit.c.knob_on = p.switch_knob;
    kit.c.text_accent = p.link.unwrap_or(p.ink);
    kit.c.knob = Color::WHITE;
    kit.c.text_faint = p.faint;
    if p.is_dark() {
        kit.c.border_base = p.field_line;
        let look = rune_kit::SwitchLook::flat(&kit);
        kit.metrics.switch_look = Some(look);
    }
    kit.metrics.segmented = Some(rune_kit::SegmentedMetrics {
        radius: super::kit::tokens::corner(super::kit::tokens::Radius::SEGMENTED),
        ..rune_kit::SegmentedMetrics::kit(&kit)
    });
    let switch = rune_kit::SwitchMetrics {
        track_width: 32.0,
        track_height: 18.0,
        knob_width: 14.0,
        knob_height: 14.0,
        inset: 2.0,
    };
    kit.metrics.switch = Some(rune_kit::BySize {
        mini: switch,
        small: switch,
        regular: switch,
        large: switch,
        extra_large: switch,
    });
    kit.ty.ui = super::roles::CONTROL.style();
    kit.ty.small = super::roles::META.style();
    kit
}

/// `kit` with the label size of a menu that fits its text.
pub fn short_menu_kit(mut kit: Kit) -> Kit {
    kit.ty.ui_medium = super::roles::CONTROL.style();
    kit
}

/// `kit` with 32 pt menu rows matching the benchmark.
pub fn menu_kit(mut kit: Kit) -> Kit {
    kit.metrics.popup_row = Some(rune_kit::PopupRowMetrics {
        height: super::kit::tokens::Space::X32,
        ..rune_kit::PopupRowMetrics::kit(&kit)
    });
    kit
}

/// Attaches submenu items to a `MenuItem`.
pub fn menu_submenu(
    item: rune_kit::MenuItem,
    entries: Vec<rune_kit::MenuItem>,
    open: bool,
) -> rune_kit::MenuItem {
    item.submenu(
        entries.into_iter().map(rune_kit::MenuEntry::item).collect(),
        open,
    )
}

/// Reading text: summary points, to-dos and answers.
pub const BODY: f32 = 13.5;
pub const BODY_LH: f32 = 22.0;

/// The largest a page title gets. Every page title goes through `display`, so one number sets
/// them all.
pub const PAGE_TITLE: f32 = 26.0;

/// Titles use bundled Fraunces by default on every platform, so Windows and Linux draw the same face.
const DISPLAY: Family = Family::Named("Fraunces");

thread_local! {
    static ACTIVE_TITLE_FONT: std::cell::Cell<sidenote::core::TitleFont> =
        const { std::cell::Cell::new(sidenote::core::TitleFont::Fraunces) };
}

/// Returns the bundled family for a stored title font choice.
pub(in crate::ui) fn title_font_family(font: sidenote::core::TitleFont) -> Family {
    use sidenote::core::TitleFont;
    match font {
        TitleFont::Fraunces => DISPLAY,
        TitleFont::Figtree => Family::Named("Figtree"),
        TitleFont::Inter => Family::Named("Inter Variable"),
    }
}

/// Sets the active display font read by [`display`].
pub(in crate::ui) fn set_title_font(font: sidenote::core::TitleFont) {
    ACTIVE_TITLE_FONT.set(font);
}

/// Returns the active display font choice.
pub(in crate::ui) fn active_title_font() -> sidenote::core::TitleFont {
    ACTIVE_TITLE_FONT.get()
}

pub fn display(size: f32) -> TextStyle {
    let size = size.min(PAGE_TITLE);
    let line_height = (size * 1.25).round().min(32.0);
    TextStyle::new(size, 400.0)
        .family(title_font_family(active_title_font()))
        .lh(line_height)
}

#[cfg(test)]
pub(super) fn builtin_palettes() -> impl Iterator<Item = (Palette, Palette)> {
    let light = [
        LightTheme::Olive,
        LightTheme::OliveSoft,
        LightTheme::Sage,
        LightTheme::Lime,
        LightTheme::Rose,
    ]
    .map(|t| (false, t, DarkTheme::default()));
    let dark = [
        DarkTheme::OliveCharcoal,
        DarkTheme::OliveLayers,
        DarkTheme::Charcoal,
        DarkTheme::Lime,
        DarkTheme::Rose,
    ]
    .map(|t| (true, LightTheme::default(), t));
    light.into_iter().chain(dark).map(|(dark, light, night)| {
        let page = palette_for(dark, light, night);
        (page, sidebar_palette_for(dark, light, night, page))
    })
}

#[cfg(test)]
mod tests {
    use super::{display, hex, palette, sidebar_palette};

    #[test]
    fn display_titles_use_mock_line_heights() {
        for (request, expected) in [
            (24.0, (24.0, 30.0)),
            (26.0, (26.0, 32.0)),
            (28.0, (26.0, 32.0)),
        ] {
            let style = display(request);
            assert_eq!(
                (style.size, style.line_height),
                expected,
                "requested {request}"
            );
        }
    }

    #[test]
    fn kit_glyphs_follow_the_icon_line_setting() {
        use crate::ui::icons;
        use sidenote::core::IconLines;
        let glyphs = |lines| {
            icons::set_icon_lines(lines);
            let glyph = super::kit(&palette(false)).glyph;
            icons::set_icon_lines(IconLines::Regular);
            [glyph.close, glyph.search, glyph.chevron_down].map(|icon| icon.body)
        };
        let regular = glyphs(IconLines::Regular);
        assert_eq!(
            regular,
            [icons::X.body, icons::SEARCH.body, icons::CHEVRON_DOWN.body]
        );
        for (bold, regular) in glyphs(IconLines::Bold).into_iter().zip(regular) {
            assert_ne!(bold, regular);
        }
    }

    #[test]
    fn dark_palette_uses_olive_charcoal_layers() {
        let page = palette(true);
        let sidebar = sidebar_palette(true, page);
        assert_eq!(
            [
                page.bg,
                page.card,
                page.raised,
                page.chip,
                sidebar.side,
                page.line,
                page.accent
            ],
            [
                "#1b1d17", "#2b2e25", "#32352c", "#353930", "#252820", "#3f4337", "#b7ce64"
            ]
            .map(hex)
        );
        assert_eq!(sidebar.line, page.line);
        assert_eq!(page.button_border, page.line);
    }

    #[test]
    fn light_palette_is_unchanged() {
        let page = palette(false);
        let sidebar = sidebar_palette(false, page);
        assert_eq!(
            [
                page.bg,
                page.card,
                page.raised,
                sidebar.side,
                page.line,
                page.accent
            ],
            [
                "#f5f0e6", "#fffdf8", "#fffdf8", "#2f3a28", "#e2d9c6", "#55682a"
            ]
            .map(hex)
        );
        assert_eq!(sidebar.line, hex("#3d4a35"));
        assert_eq!(page.button_border, hex("#d8ceb9"));
        assert_eq!([sidebar.chip, sidebar.sel], ["#3b4732", "#45533b"].map(hex));
    }

    #[test]
    fn custom_accent_helpers_round_trip_hex_and_preserve_builtin_palettes() {
        use super::{
            MIN_READABLE_ACCENT_CONTRAST, accent_color, base_accent_rgb, format_hex_accent,
            palette_for, palette_for_overrides, parse_hex_accent, text_contrast_ratio,
        };
        use sidenote::core::{DarkTheme, LightTheme};

        assert_eq!(parse_hex_accent("#3a63c9"), Some([58, 99, 201]));
        assert_eq!(parse_hex_accent(" 3A63C9 "), Some([58, 99, 201]));
        assert_eq!(parse_hex_accent("#12345"), None);
        assert_eq!(parse_hex_accent("zzzzzz"), None);
        assert_eq!(format_hex_accent([58, 99, 201]), "#3a63c9");

        let builtin = palette_for(false, LightTheme::Sage, DarkTheme::Charcoal);
        let custom = palette_for_overrides(
            false,
            LightTheme::Sage,
            DarkTheme::Charcoal,
            Some([58, 99, 201]),
            &Default::default(),
        );
        assert_eq!(custom.accent, accent_color([58, 99, 201]));
        assert_eq!(custom.button_fill, accent_color([58, 99, 201]));
        assert_eq!(
            palette_for(false, LightTheme::Sage, DarkTheme::Charcoal).accent,
            builtin.accent
        );

        let sage_accent = base_accent_rgb(false, LightTheme::Sage, DarkTheme::Charcoal);
        assert_eq!(format_hex_accent(sage_accent), "#4a6320");
        assert!(text_contrast_ratio([245, 245, 235], builtin.bg) < MIN_READABLE_ACCENT_CONTRAST);
        assert!(text_contrast_ratio([40, 60, 20], builtin.bg) >= MIN_READABLE_ACCENT_CONTRAST);
    }

    #[test]
    fn twenty_colour_tokens_have_unique_ids_and_groups() {
        use super::{ColourGroup, ColourToken};
        use std::collections::BTreeSet;

        assert_eq!(ColourToken::ALL.len(), 20);
        let ids: BTreeSet<&str> = ColourToken::ALL.iter().map(|t| t.id()).collect();
        assert_eq!(ids.len(), 20);
        for token in ColourToken::ALL {
            assert_eq!(ColourToken::from_id(token.id()), Some(token));
            assert!(!token.label().is_empty());
            assert!(!token.picker_name().is_empty());
        }
        assert_eq!(ColourToken::from_id("unknown"), None);
        let count = |group| {
            ColourToken::ALL
                .iter()
                .filter(|t| t.group() == group)
                .count()
        };
        assert_eq!(count(ColourGroup::Page), 6);
        assert_eq!(count(ColourGroup::Text), 4);
        assert_eq!(count(ColourGroup::Accent), 3);
        assert_eq!(count(ColourGroup::Sidebar), 4);
        assert_eq!(count(ColourGroup::Status), 3);
    }

    #[test]
    fn empty_overrides_leave_every_builtin_palette_byte_for_byte_unchanged() {
        use super::{
            palette_epoch, palette_for, palette_for_overrides, sidebar_palette_for,
            sidebar_palette_for_overrides,
        };
        use sidenote::core::{DarkTheme, LightTheme};
        use std::collections::BTreeMap;

        let empty = BTreeMap::new();
        for light in [
            LightTheme::Olive,
            LightTheme::OliveSoft,
            LightTheme::Sage,
            LightTheme::Lime,
            LightTheme::Rose,
        ] {
            let base = palette_for(false, light, DarkTheme::OliveCharcoal);
            let same = palette_for_overrides(false, light, DarkTheme::OliveCharcoal, None, &empty);
            assert_eq!(palette_epoch(&base), palette_epoch(&same), "{light:?}");
            let base_side = sidebar_palette_for(false, light, DarkTheme::OliveCharcoal, base);
            let same_side = sidebar_palette_for_overrides(
                false,
                light,
                DarkTheme::OliveCharcoal,
                None,
                &empty,
                same,
            );
            assert_eq!(
                palette_epoch(&base_side),
                palette_epoch(&same_side),
                "{light:?} sidebar"
            );
        }
        for dark in [
            DarkTheme::OliveCharcoal,
            DarkTheme::OliveLayers,
            DarkTheme::Charcoal,
            DarkTheme::Lime,
            DarkTheme::Rose,
        ] {
            let base = palette_for(true, LightTheme::Olive, dark);
            let same = palette_for_overrides(true, LightTheme::Olive, dark, None, &empty);
            assert_eq!(palette_epoch(&base), palette_epoch(&same), "{dark:?}");
            let base_side = sidebar_palette_for(true, LightTheme::Olive, dark, base);
            let same_side =
                sidebar_palette_for_overrides(true, LightTheme::Olive, dark, None, &empty, same);
            assert_eq!(
                palette_epoch(&base_side),
                palette_epoch(&same_side),
                "{dark:?} sidebar"
            );
        }
    }

    #[test]
    fn derived_colours_follow_their_token_and_ignore_unrelated_changes() {
        use super::{
            ColourToken, accent_color, palette_for, palette_for_overrides, sidebar_palette_for,
            sidebar_palette_for_overrides,
        };
        use sidenote::core::{DarkTheme, LightTheme};
        use std::collections::BTreeMap;

        let base = palette_for(false, LightTheme::Olive, DarkTheme::OliveCharcoal);
        let base_side =
            sidebar_palette_for(false, LightTheme::Olive, DarkTheme::OliveCharcoal, base);

        let mut ok_override = BTreeMap::new();
        ok_override.insert(ColourToken::Ok.id().into(), [20, 140, 180]);
        let changed = palette_for_overrides(
            false,
            LightTheme::Olive,
            DarkTheme::OliveCharcoal,
            None,
            &ok_override,
        );
        assert_eq!(changed.ok, accent_color([20, 140, 180]));
        assert_ne!(changed.okbg, base.okbg);
        assert_eq!(changed.warnbg, base.warnbg);
        assert_eq!(changed.danger_border, base.danger_border);
        assert_eq!(changed.mark, base.mark);

        let mut side_override = BTreeMap::new();
        side_override.insert(ColourToken::SideBg.id().into(), [40, 50, 70]);
        let side_page = palette_for_overrides(
            false,
            LightTheme::Olive,
            DarkTheme::OliveCharcoal,
            None,
            &side_override,
        );
        let side_changed = sidebar_palette_for_overrides(
            false,
            LightTheme::Olive,
            DarkTheme::OliveCharcoal,
            None,
            &side_override,
            side_page,
        );
        assert_eq!(side_changed.side, accent_color([40, 50, 70]));
        assert_ne!(side_changed.chip, base_side.chip);
        assert_ne!(side_changed.line, base_side.line);
        assert_eq!(side_changed.okbg, base.okbg);
    }

    #[test]
    fn nearest_readable_passes_for_every_text_token_and_is_the_least_move() {
        use super::{
            ColourGroup, ColourToken, MIN_READABLE_ACCENT_CONTRAST, accent_color, contrast_ratio,
            nearest_readable_rgb, palette_for, sidebar_palette_for, token_rgb,
        };
        use sidenote::core::{DarkTheme, LightTheme};

        let impossible_bg = accent_color([120, 120, 120]);
        assert_eq!(
            nearest_readable_rgb([120, 120, 120], impossible_bg, 7.0),
            None
        );

        for (dark, light, night) in [
            (false, LightTheme::Olive, DarkTheme::OliveCharcoal),
            (true, LightTheme::Olive, DarkTheme::OliveCharcoal),
        ] {
            let page = palette_for(dark, light, night);
            let side = sidebar_palette_for(dark, light, night, page);
            for token in ColourToken::ALL {
                let bg = match token {
                    ColourToken::ButtonInk => page.accent,
                    ColourToken::SideInk | ColourToken::SideSoft => side.side,
                    ColourToken::Accent | ColourToken::Link => page.bg,
                    t if matches!(t.group(), ColourGroup::Text | ColourGroup::Status) => page.bg,
                    _ => continue,
                };
                let start = if dark { [70, 75, 65] } else { [200, 205, 190] };
                let suggested = nearest_readable_rgb(start, bg, MIN_READABLE_ACCENT_CONTRAST)
                    .expect("a readable colour exists on theme backgrounds");
                assert!(
                    contrast_ratio(accent_color(suggested), bg) >= MIN_READABLE_ACCENT_CONTRAST,
                    "{token:?} dark={dark}: {suggested:?}"
                );
                let step_back = |c: u8, s: u8| {
                    if c < s {
                        c.saturating_add(1)
                    } else if c > s {
                        c.saturating_sub(1)
                    } else {
                        c
                    }
                };
                let closer = [
                    step_back(suggested[0], start[0]),
                    step_back(suggested[1], start[1]),
                    step_back(suggested[2], start[2]),
                ];
                if closer != start && closer != suggested {
                    assert!(
                        contrast_ratio(accent_color(closer), bg) < MIN_READABLE_ACCENT_CONTRAST,
                        "{token:?} dark={dark}: {closer:?} already passed"
                    );
                }
                let unchanged = token_rgb(token, page, side);
                assert_eq!(
                    nearest_readable_rgb(unchanged, bg, MIN_READABLE_ACCENT_CONTRAST),
                    Some(unchanged)
                );
            }
        }
    }
}

/// The sans list. Figtree draws Latin, with Inter behind it. Windows ships Nirmala UI, which
/// draws Telugu and Devanagari, so text in those scripts, such as the Telugu examples in the
/// translation prompt, shows letters and not empty boxes. Linux bundles Noto Sans Devanagari
/// and Noto Sans Telugu for the same job. Rune has no Telugu fallback of its own.
#[cfg(windows)]
pub const SANS: &str = "Figtree, Inter Variable, Nirmala UI";
#[cfg(not(windows))]
pub const SANS: &str = "Figtree, Inter Variable, Noto Sans Devanagari, Noto Sans Telugu";

/// The bundled faces every platform loads: Figtree for text, Fraunces for titles and Inter
/// as the mono slot's name and a Latin fallback. The one variable Inter file registers
/// under its official family name, "Inter Variable": it carries no typographic family
/// name, so "Inter" alone would miss it and fall through to Figtree.
fn bundled() -> Vec<&'static [u8]> {
    vec![
        include_bytes!("../../assets/fonts/Figtree-Variable.ttf"),
        include_bytes!("../../assets/fonts/Fraunces-Variable.ttf"),
        include_bytes!("../../assets/fonts/Inter-Variable.ttf"),
    ]
}

/// Linux uses only the repo's licensed fonts, with Noto for Devanagari and Telugu.
#[cfg(not(windows))]
pub fn fonts() -> &'static [&'static [u8]] {
    let mut list = bundled();
    list.extend([
        include_bytes!("../../assets/fonts/NotoSansDevanagari-Variable.ttf").as_slice(),
        include_bytes!("../../assets/fonts/NotoSansTelugu-Variable.ttf").as_slice(),
    ]);
    Box::leak(list.into_boxed_slice())
}

/// The bundled faces, plus Nirmala UI from Windows for the scripts they lack.
#[cfg(windows)]
pub fn fonts() -> &'static [&'static [u8]] {
    let mut list = bundled();
    let dir = std::env::var_os("WINDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "C:\\Windows".into())
        .join("Fonts");
    if let Ok(bytes) = std::fs::read(dir.join("nirmala.ttc")) {
        // Read once at startup and kept for the life of the process, as Rune requires.
        list.push(Box::leak(bytes.into_boxed_slice()));
    }
    Box::leak(list.into_boxed_slice())
}

#[cfg(test)]
mod token_tests {
    use super::*;

    #[test]
    fn classic_base_keeps_its_light_and_dark_colours() {
        for dark in [false, true] {
            let p = component_palette(&classic::meaning(dark));
            for (name, actual, light, night) in [
                ("bg", p.bg, "#fcfbf8", "#1a1a18"),
                ("card", p.card, "#ffffff", "#242422"),
                ("raised", p.raised, "#ffffff", "#2a2a28"),
                ("side", p.side, "#f3f2ed", "#141413"),
                ("ink", p.ink, "#1e1e1c", "#e9e7e1"),
                ("body", p.body, "#3e3d39", "#d6d3cc"),
                ("soft", p.soft, "#5d5b55", "#bcb9b0"),
                ("faint", p.faint, "#6b6861", "#b0ada4"),
                ("line", p.line, "#e6e3db", "#302f2c"),
                ("mark", p.mark, "#95928a", "#77746d"),
                ("accent", p.accent, "#b8452a", "#ee8566"),
                ("ok", p.ok, "#1d7a4c", "#69c995"),
                ("okbg", p.okbg, "#e4f3eb", "#1b2c22"),
                ("warn", p.warn, "#9a5800", "#e3aa55"),
                ("warnbg", p.warnbg, "#fcf0dc", "#33281a"),
                ("open", p.open, "#6a4ea3", "#b49ee3"),
                ("chip", p.chip, "#efede7", "#2a2a27"),
                ("sel", p.sel, "#eceae4", "#2f2f2c"),
                ("hit", p.hit, "#fff3c4", "#363019"),
                ("shadow", p.shadow, "#1e1e1c1f", "#00000066"),
                ("scrim", p.scrim, "#1e1e1c73", "#000000b3"),
                ("button_fill", p.button_fill, "#b8452a", "#ee8566"),
                ("button_ink", p.button_ink, "#ffffff", "#1f2328"),
                ("switch_on", p.switch_on, "#1d7a4c", "#69c995"),
                ("switch_knob", p.switch_knob, "#ffffff", "#12251a"),
                ("button_border", p.button_border, "#dcd9d2", "#302f2c"),
                ("danger", p.danger, "#a92b30", "#f29b99"),
                ("danger_border", p.danger_border, "#efc5c5", "#704345"),
                ("button_hover", p.button_hover, "#00000008", "#ffffff0f"),
                ("button_pressed", p.button_pressed, "#00000014", "#ffffff1f"),
                (
                    "primary_hover",
                    p.button_primary_hover,
                    "#00000014",
                    "#ffffff14",
                ),
                (
                    "primary_pressed",
                    p.button_primary_pressed,
                    "#00000029",
                    "#ffffff24",
                ),
                ("segment_on", p.segment_on, "#ffffff", "#5f6459"),
                ("field_line", p.field_line, "#dcd9d2", "#6a7061"),
            ] {
                assert_eq!(
                    actual,
                    hex(if dark { night } else { light }),
                    "{name}, dark={dark}"
                );
            }
        }
    }

    #[test]
    fn default_palette_is_olive() {
        assert_eq!(
            PRESETS.map(|(name, _)| name),
            ["Olive", "Lime", "Rose Clay"]
        );
        for dark in [false, true] {
            let p = palette(dark);
            let olive = component_palette(&olive(dark));
            assert_eq!(p.link, olive.link, "link, dark={dark}");
            for (name, actual, expected) in [
                ("bg", p.bg, olive.bg),
                ("card", p.card, olive.card),
                ("raised", p.raised, olive.raised),
                ("side", p.side, olive.side),
                ("ink", p.ink, olive.ink),
                ("body", p.body, olive.body),
                ("soft", p.soft, olive.soft),
                ("faint", p.faint, olive.faint),
                ("line", p.line, olive.line),
                ("mark", p.mark, olive.mark),
                ("accent", p.accent, olive.accent),
                ("ok", p.ok, olive.ok),
                ("okbg", p.okbg, olive.okbg),
                ("warn", p.warn, olive.warn),
                ("warnbg", p.warnbg, olive.warnbg),
                ("open", p.open, olive.open),
                ("chip", p.chip, olive.chip),
                ("sel", p.sel, olive.sel),
                ("hit", p.hit, olive.hit),
                ("shadow", p.shadow, olive.shadow),
                ("scrim", p.scrim, olive.scrim),
                ("button_fill", p.button_fill, olive.button_fill),
                ("button_ink", p.button_ink, olive.button_ink),
                ("switch_on", p.switch_on, olive.switch_on),
                ("switch_knob", p.switch_knob, olive.switch_knob),
                ("button_border", p.button_border, olive.button_border),
                ("danger", p.danger, olive.danger),
                ("danger_border", p.danger_border, olive.danger_border),
                ("button_hover", p.button_hover, olive.button_hover),
                ("button_pressed", p.button_pressed, olive.button_pressed),
                (
                    "button_primary_hover",
                    p.button_primary_hover,
                    olive.button_primary_hover,
                ),
                (
                    "button_primary_pressed",
                    p.button_primary_pressed,
                    olive.button_primary_pressed,
                ),
                ("segment_on", p.segment_on, olive.segment_on),
                ("field_line", p.field_line, olive.field_line),
            ] {
                assert_eq!(actual, expected, "{name}, dark={dark}");
            }
        }
    }

    #[test]
    fn olive_text_colours_resolve_independently() {
        let text = |p: Palette| [p.ink, p.body, p.soft, p.faint, p.link.unwrap()];
        let light = LightTheme::Olive;
        let dark = DarkTheme::OliveCharcoal;
        let page = palette_for(true, light, dark);
        assert_eq!(
            text(page),
            ["#f0f2ea", "#e0e2d6", "#b7baab", "#a7a890", "#b8cf6c"].map(hex)
        );
        assert_eq!(
            text(palette_for(true, light, DarkTheme::OliveLayers)),
            ["#f0f2e8", "#e0e3d3", "#b8bda7", "#a3a992", "#b4cc62"].map(hex)
        );
        assert_eq!(
            text(palette_for(false, light, dark)),
            ["#1f2118", "#3b3d31", "#4f5143", "#5f6152", "#55682a"].map(hex)
        );
        let original = ["#eef0e6", "#d3d7c6", "#b3b8a2", "#a7a890", "#b8cf6c"].map(hex);
        assert_eq!(text(sidebar_palette_for(true, light, dark, page)), original);
        assert_eq!(
            text(preset_palettes(ThemePreset::Custom, None, true).page),
            original
        );
    }

    #[test]
    fn component_palette_maps_meanings_independently() {
        let mut meaning = classic::meaning(false);
        meaning.page.focus_ring = hex("#ff0000");
        meaning.accent_solid = hex("#0000ff");
        meaning.sidebar.text.primary = hex("#ffffff");
        let p = component_palette(&meaning);
        assert_eq!(p.accent, meaning.page.focus_ring);
        assert_eq!(p.button_fill, meaning.accent_solid);
        assert_eq!(p.switch_on, meaning.positive);
        assert_eq!(p.ink, meaning.page.text.primary);
        assert_eq!(p.side, meaning.sidebar.fill);
        assert_eq!(p.raised, meaning.floating_surface);
    }

    #[test]
    fn olive_light_sidebar_popovers_keep_the_page_palette() {
        let meaning = olive(false);
        let p = component_palette(&meaning);
        assert_eq!(meaning.sidebar.text.primary, hex("#f3f1e8"));
        assert_eq!(meaning.sidebar.quiet_fill, hex("#3b4732"));
        assert_eq!(meaning.sidebar.selected_fill, hex("#45533b"));
        assert_eq!(meaning.sidebar.border_subtle, hex("#3d4a35"));
        assert_eq!(p.raised, hex("#fffdf8"));
        assert_eq!(p.ink, hex("#1f2118"));
    }
}

#[cfg(test)]
mod preset_role_tests {
    use super::*;

    const PRESETS: [ThemePreset; 4] = [
        ThemePreset::Olive,
        ThemePreset::Lime,
        ThemePreset::RoseClay,
        ThemePreset::Custom,
    ];

    #[test]
    fn lookup_maps_each_preset_and_mode_to_component_roles() {
        use ThemePreset::{Custom, Lime, Olive, RoseClay};

        for (preset, dark, focus, button, switch) in [
            (Olive, false, "#55682a", "#55682a", "#55682a"),
            (Olive, true, "#b7ce64", "#b7ce64", "#b7ce64"),
            (Lime, false, "#3f6212", "#c8f53a", "#14160f"),
            (Lime, true, "#c8f53a", "#c8f53a", "#c8f53a"),
            (RoseClay, false, "#a3244f", "#a3244f", "#a3244f"),
            (RoseClay, true, "#f07aa0", "#f07aa0", "#f07aa0"),
            (Custom, false, "#3a63c9", "#3a63c9", "#3a63c9"),
            (Custom, true, "#47a2d2", "#47a2d2", "#47a2d2"),
        ] {
            let rgb = if dark { [71, 162, 210] } else { [58, 99, 201] };
            let page = preset_palettes(preset, Some(rgb), dark).page;
            assert_eq!(
                [page.accent, page.button_fill, page.switch_on],
                [focus, button, switch].map(hex),
                "{preset:?}, dark={dark}"
            );
            if preset == Custom {
                let ink = if dark { Color::BLACK } else { Color::WHITE };
                assert_eq!(page.button_ink, ink);
                assert_eq!(page.switch_knob, ink);
            }
        }

        for (preset, page, sidebar, card) in [
            (Olive, "#f5f0e6", "#2f3a28", "#fffdf8"),
            (Lime, "#fbfcf7", "#f1f3ea", "#ffffff"),
            (RoseClay, "#fbf4f2", "#f4e6e2", "#fffbfa"),
            (Custom, "#f5f0e6", "#2f3a28", "#fffdf8"),
        ] {
            let p = preset_palettes(preset, None, false);
            assert_eq!(
                [p.page.bg, p.sidebar.side, p.page.card],
                [page, sidebar, card].map(hex),
                "{preset:?}"
            );
        }
    }

    #[test]
    fn every_dark_preset_has_the_approved_layers() {
        for preset in [ThemePreset::Olive, ThemePreset::Custom] {
            let p = preset_palettes(preset, None, true);
            assert_eq!(
                [
                    p.page.bg,
                    p.sidebar.side,
                    p.page.card,
                    p.page.raised,
                    p.page.line
                ],
                ["#1b1d17", "#252820", "#2b2e25", "#32352c", "#3f4337"].map(hex),
                "{preset:?}"
            );
            assert_eq!(p.sidebar.line, hex("#3f4337"));
            assert_eq!(p.page.button_border, hex("#3f4337"));
        }

        for (theme, expected) in [
            (
                DarkTheme::OliveCharcoal,
                ["#1b1d17", "#252820", "#2b2e25", "#32352c", "#3f4337"],
            ),
            (
                DarkTheme::OliveLayers,
                ["#12150e", "#20281a", "#272f1f", "#2e3724", "#38422d"],
            ),
            (
                DarkTheme::Charcoal,
                ["#181916", "#282a24", "#2d2f29", "#34362e", "#3d3f37"],
            ),
            (
                DarkTheme::Lime,
                ["#0e0f0d", "#0a0b09", "#171915", "#1d1f1a", "#2a2d26"],
            ),
            (
                DarkTheme::Rose,
                ["#1a1214", "#140d0f", "#231a1c", "#2b2023", "#3a2b2e"],
            ),
        ] {
            let page = palette_for(true, LightTheme::Olive, theme);
            let sidebar = sidebar_palette_for(true, LightTheme::Olive, theme, page);
            assert_eq!(
                [page.bg, sidebar.side, page.card, page.raised, page.line],
                expected.map(hex),
                "{theme:?}"
            );
            assert_eq!(page.button_border, hex(expected[4]), "{theme:?}");
        }
    }

    #[test]
    fn every_new_theme_keeps_four_and_a_half_to_one_text_contrast() {
        let mut failures = Vec::new();
        let all_tokens: Vec<(&str, MeaningTokens)> = vec![
            ("olive light", light_tokens_for(LightTheme::Olive)),
            ("olive soft light", light_tokens_for(LightTheme::OliveSoft)),
            ("sage light", light_tokens_for(LightTheme::Sage)),
            ("lime light", light_tokens_for(LightTheme::Lime)),
            ("rose light", light_tokens_for(LightTheme::Rose)),
            (
                "olive charcoal dark",
                dark_tokens_for(DarkTheme::OliveCharcoal),
            ),
            ("olive layers dark", dark_tokens_for(DarkTheme::OliveLayers)),
            ("charcoal dark", dark_tokens_for(DarkTheme::Charcoal)),
            ("lime dark", dark_tokens_for(DarkTheme::Lime)),
            ("rose dark", dark_tokens_for(DarkTheme::Rose)),
        ];
        for (label, tokens) in all_tokens {
            let p = component_palette(&tokens);
            let k = kit(&p);
            let plain = [p.bg, p.card, p.raised, p.chip, p.sel, p.hit];
            let side = tokens.sidebar;
            let sidebar_fills = [side.fill, side.quiet_fill, side.selected_fill];
            for (name, ink, fills) in [
                ("ink", p.ink, plain.as_slice()),
                ("body", p.body, plain.as_slice()),
                ("soft", p.soft, plain.as_slice()),
                ("faint", p.faint, plain.as_slice()),
                ("sidebar ink", side.text.primary, sidebar_fills.as_slice()),
                ("sidebar body", side.text.body, sidebar_fills.as_slice()),
                (
                    "sidebar soft",
                    side.text.secondary,
                    sidebar_fills.as_slice(),
                ),
                (
                    "sidebar faint",
                    side.text.tertiary,
                    sidebar_fills.as_slice(),
                ),
                ("accent", p.accent, &[p.bg, p.card, p.raised][..]),
                ("sidebar accent", side.focus_ring, &[side.fill][..]),
                ("link", k.c.text_accent, &[p.bg, p.card, p.raised][..]),
                ("danger", p.danger, &[p.bg, p.card, p.raised][..]),
                ("ok", p.ok, &[p.bg, p.card, p.okbg][..]),
                (
                    "warn",
                    p.warn,
                    &[p.bg, p.card, p.raised, p.chip, p.warnbg][..],
                ),
                ("button ink", p.button_ink, &[p.button_fill][..]),
                ("switch knob", p.switch_knob, &[p.switch_on][..]),
            ] {
                for (i, &fill) in fills.iter().enumerate() {
                    let r = ratio(ink, fill);
                    if r < 4.5 {
                        failures.push(format!("{label} {name} on fill {i}: {r:.2}"));
                    }
                }
            }
        }
        assert!(failures.is_empty(), "below 4.5:1: {failures:#?}");
    }

    #[test]
    fn dark_segment_field_and_switch_edges_clear_their_targets() {
        for preset in PRESETS {
            let p = preset_palettes(preset, None, true).page;
            let segment = ratio(p.segment_on, p.chip);
            assert!(
                segment >= 1.35,
                "{preset:?} segment vs track: {segment:.2}:1"
            );
            assert!(
                p.segment_on.luminance() > p.chip.luminance(),
                "{preset:?} segment is not raised over its track"
            );
            let label = ratio(p.ink, p.segment_on);
            assert!(label >= 4.5, "{preset:?} label on segment: {label:.2}:1");
            for (name, fill) in [("card", p.card), ("chip", p.chip)] {
                let edge = ratio(p.field_line, fill);
                assert!(edge >= 1.8, "{preset:?} field edge vs {name}: {edge:.2}:1");
            }
            let knob = ratio(p.switch_knob, p.switch_on);
            assert!(knob >= 3.0, "{preset:?} knob vs on-track: {knob:.2}:1");
            let k = kit(&p);
            assert_eq!(k.c.border_base, p.field_line, "{preset:?}");
            let look = k.metrics.switch_look.expect("dark flat switch look");
            assert!(!look.knob_depth && !look.sheen, "{preset:?}");
        }
    }

    #[test]
    fn light_segment_and_field_values_are_unchanged() {
        use ThemePreset::{Lime, Olive, RoseClay};

        for (preset, card, field) in [
            (Olive, "#fffdf8", "#d8ceb9"),
            (Lime, "#ffffff", "#d6dbc8"),
            (RoseClay, "#fffbfa", "#e5cfc9"),
        ] {
            let p = preset_palettes(preset, None, false).page;
            assert_eq!(p.segment_on, hex(card), "{preset:?}");
            assert_eq!(p.segment_on, p.card, "{preset:?}");
            assert_eq!(p.field_line, hex(field), "{preset:?}");
            assert_eq!(p.field_line, p.button_border, "{preset:?}");
            let k = kit(&p);
            assert!(k.metrics.switch_look.is_none(), "{preset:?}");
        }
    }

    #[test]
    fn logo_roles_match_the_preset_and_clear_three_to_one_on_each_surface() {
        use ThemePreset::{Custom, Lime, Olive, RoseClay};

        for (preset, dark, custom, expected) in [
            (
                Olive,
                false,
                None,
                ["#55682a", "#b8cf6c", "#55682a", "#b7ce64"],
            ),
            (Olive, true, None, ["#b7ce64"; 4]),
            (
                Lime,
                false,
                None,
                ["#3f6212", "#3f6212", "#3f6212", "#c8f53a"],
            ),
            (Lime, true, None, ["#c8f53a"; 4]),
            (
                RoseClay,
                false,
                None,
                ["#a3244f", "#a3244f", "#a3244f", "#f07aa0"],
            ),
            (RoseClay, true, None, ["#f07aa0"; 4]),
            (
                Custom,
                false,
                Some([58, 99, 201]),
                ["#3a63c9", "#b8cf6c", "#3a63c9", "#3a63c9"],
            ),
            (Custom, true, Some([71, 162, 210]), ["#47a2d2"; 4]),
        ] {
            let p = preset_palettes(preset, custom, dark);
            let logo = p.logo_accent;
            for ((surface, tip, fill), expected) in [
                ("page", logo.page, p.page.bg),
                ("sidebar", logo.sidebar, p.sidebar.side),
                ("card", logo.card, p.page.card),
                ("tile", logo.tile, hex("#1e1e1c")),
            ]
            .into_iter()
            .zip(expected)
            {
                assert_eq!(tip, hex(expected), "{preset:?}, dark={dark}, {surface}");
                let contrast = ratio(tip, fill);
                assert!(
                    contrast >= 3.0,
                    "{preset:?}, dark={dark}, {surface}: {contrast:.2}:1"
                );
            }
        }
    }

    #[test]
    fn custom_guards_the_page_sidebar_and_tile_independently() {
        for (dark, accent, page, sidebar, tile) in [
            (false, Some([58, 99, 201]), "#3a63c9", "#b8cf6c", "#3a63c9"),
            (false, Some([238; 3]), "#55682a", "#eeeeee", "#eeeeee"),
            (true, Some([20; 3]), "#b7ce64", "#b7ce64", "#b7ce64"),
            (false, None, "#55682a", "#b8cf6c", "#b7ce64"),
            (true, None, "#b7ce64", "#b7ce64", "#b7ce64"),
        ] {
            let p = preset_palettes(ThemePreset::Custom, accent, dark);
            for (palette, expected, fills) in [
                (p.page, page, &[p.page.bg, p.page.card, p.page.raised][..]),
                (p.sidebar, sidebar, &[p.sidebar.side][..]),
            ] {
                assert_eq!(
                    [palette.accent, palette.button_fill, palette.switch_on],
                    [hex(expected); 3],
                    "{accent:?}, dark={dark}"
                );
                assert_eq!(
                    palette.logo_accent,
                    hex(expected),
                    "logo tip, {accent:?}, dark={dark}"
                );
                assert!(fills.iter().all(|&fill| ratio(palette.accent, fill) >= 3.0));
                assert!(ratio(palette.button_ink, palette.button_fill) >= 4.5);
                assert!(ratio(palette.switch_knob, palette.switch_on) >= 4.5);
            }
            let logo = p.logo_accent;
            assert_eq!(
                [logo.page, logo.sidebar, logo.card, logo.tile],
                [page, sidebar, page, tile].map(hex),
                "{accent:?}, dark={dark}"
            );
        }
    }

    #[test]
    fn custom_page_accent_has_a_three_to_one_boundary() {
        // The raised card is the limiting fill for these dark accents.
        for (rgb, candidate, expected, boundary) in [
            ([124; 3], "#7c7c7c", "#b7ce64", 2.95..3.0),
            ([125; 3], "#7d7d7d", "#7d7d7d", 3.0..3.05),
        ] {
            let p = preset_palettes(ThemePreset::Custom, Some(rgb), true).page;
            assert!(boundary.contains(&ratio(hex(candidate), p.raised)));
            assert_eq!([p.accent, p.button_fill, p.switch_on], [hex(expected); 3]);
            assert!(ratio(p.accent, p.raised) >= 3.0);
            assert!(ratio(p.button_ink, p.button_fill) >= 4.5);
            assert!(ratio(p.switch_knob, p.switch_on) >= 4.5);
        }
    }
}

#[cfg(test)]
mod quiet_ink_switch_tests {
    use super::*;

    #[test]
    fn the_sans_list_leads_with_figtree_and_names_the_indic_fallback() {
        assert!(SANS.starts_with("Figtree"));
        assert_eq!(SANS.contains("Nirmala UI"), cfg!(windows));
    }

    #[test]
    fn off_switches_keep_a_light_knob_in_both_themes() {
        for dark in [false, true] {
            let k = kit(&palette(dark));
            assert_eq!(k.c.knob, Color::WHITE);
            assert_ne!(k.c.knob, k.c.layer_04);
        }
    }

    #[test]
    fn classic_on_switches_use_the_positive_status_color_in_both_themes() {
        for dark in [false, true] {
            let p = component_palette(&classic::meaning(dark));
            let k = kit(&p);
            assert_eq!(k.c.bg_accent, p.ok);
            assert_eq!(k.c.bg_accent, p.switch_on);
            assert_eq!(k.c.knob_on, p.switch_knob);
            assert_ne!(k.c.bg_accent, p.accent);
            assert_ne!(k.c.bg_accent, p.button_fill);
            assert_eq!(k.c.text_accent, p.ink);
        }
    }

    #[test]
    fn olive_on_switches_use_the_accent_in_both_themes() {
        for dark in [false, true] {
            let p = palette(dark);
            let k = kit(&p);
            assert_eq!(k.c.bg_accent, p.accent);
            assert_eq!(k.c.bg_accent, p.switch_on);
            assert_eq!(k.c.knob_on, p.switch_knob);
            assert_ne!(k.c.bg_accent, p.ok);
            assert_eq!(k.c.text_accent, p.link.unwrap());
        }
    }
}

#[cfg(test)]
mod type_and_contrast_tests {
    use super::*;
    use rune::text::{PositionedItem, TextSystem};

    const HINDI: &str = "\u{92f}\u{939} \u{90f}\u{915} \u{92a}\u{930}\u{940}\u{915}\u{94d}\u{937}\u{923} \u{935}\u{93e}\u{915}\u{94d}\u{92f} \u{939}\u{948}";
    const TELUGU: &str = "\u{c07}\u{c26}\u{c3f} \u{c12}\u{c15} \u{c2a}\u{c30}\u{c40}\u{c15}\u{c4d}\u{c37} \u{c35}\u{c3e}\u{c15}\u{c4d}\u{c2f}\u{c02}";

    fn glyph_ids(ts: &mut TextSystem, text: &str, style: TextStyle) -> Vec<u32> {
        let layout = ts.layout_rich(text, &[], style, 1.0, None);
        let mut ids = Vec::new();
        for line in layout.lines() {
            for item in line.items() {
                if let PositionedItem::GlyphRun(run) = item {
                    ids.extend(run.glyphs().map(|g| g.id));
                }
            }
        }
        ids
    }

    fn system() -> TextSystem {
        TextSystem::new(fonts(), (SANS, "Inter Variable"))
    }

    #[test]
    fn time_role_gives_recording_times_equal_width() {
        let mut ts = system();
        let style = crate::ui::roles::TIME.style();
        let narrow = ts.layout_rich("11:11", &[], style, 1.0, None).width();
        let wide = ts.layout_rich("22:22", &[], style, 1.0, None).width();
        assert!((narrow - wide).abs() < 0.01, "{narrow} vs {wide}");
    }

    #[test]
    fn meeting_renderers_use_no_mono_family() {
        for (name, source) in [
            ("roles", include_str!("roles.rs")),
            ("meeting", include_str!("meeting.rs")),
            ("reading", include_str!("meeting/reading.rs")),
            ("widgets", include_str!("widgets.rs")),
            ("tasks", include_str!("tasks.rs")),
            ("todo", include_str!("todo.rs")),
        ] {
            let source: String = source.split_whitespace().collect();
            for mono in [".mono(", "Family::Mono", "Family::SystemMono", "mono:true"] {
                assert!(!source.contains(mono), "{name} requests {mono}");
            }
        }
    }

    #[test]
    fn titles_draw_in_fraunces_and_text_in_figtree_not_in_inter() {
        let mut ts = system();
        let word = "Hamburgefonstiv 1234";
        let text = glyph_ids(&mut ts, word, TextStyle::new(14.0, 400.0));
        let inter = glyph_ids(
            &mut ts,
            word,
            TextStyle::new(14.0, 400.0).family(Family::Named("Inter Variable")),
        );
        let title = glyph_ids(&mut ts, word, display(26.0));
        assert_ne!(text, inter, "text still falls through to Inter");
        assert_ne!(title, text, "titles still draw in the text face");
        assert!(title.iter().chain(&text).all(|id| *id != 0));
    }

    #[test]
    fn a_page_title_never_passes_the_shared_size() {
        assert_eq!(display(40.0).size, PAGE_TITLE);
        assert_eq!(display(16.0).size, 16.0);
    }

    #[test]
    fn figtree_semibold_is_a_real_weight_of_the_variable_face() {
        let mut ts = system();
        let (regular, _) = ts.measure("Meeting notes", TextStyle::new(14.0, 400.0), 1.0);
        let (bold, _) = ts.measure("Meeting notes", TextStyle::new(14.0, 600.0), 1.0);
        assert!(
            bold > regular,
            "600 measured {bold}, 400 measured {regular}"
        );
    }

    /// Inter is one variable face now, so the text system must resolve it at every weight
    /// the UI requests, with the same glyphs at a wider advance as the weight climbs. A
    /// face that only carried one static weight would measure all three the same.
    #[test]
    fn variable_inter_resolves_at_each_requested_weight() {
        let mut ts = system();
        let sample = "Hamburgefonstiv 1234";
        let mut previous = 0.0;
        let mut first_ids = Vec::new();
        for weight in [400.0, 500.0, 600.0] {
            let style = TextStyle::new(14.0, weight).family(Family::Named("Inter Variable"));
            let (width, _) = ts.measure(sample, style, 1.0);
            assert!(
                width > previous,
                "weight {weight} measured {width}, not past {previous}"
            );
            previous = width;
            let ids = glyph_ids(&mut ts, sample, style);
            assert!(!ids.is_empty() && ids.iter().all(|id| *id != 0), "{ids:?}");
            if first_ids.is_empty() {
                first_ids = ids;
            } else {
                assert_eq!(ids, first_ids, "weight {weight} drew different glyphs");
            }
        }
    }

    /// The variable Inter face must carry every character the UI sets in it: Latin
    /// letters, digits, punctuation and the € ₹ – — “ ” the notes actually contain,
    /// at each of the three weights, with no .notdef box (id 0).
    #[test]
    fn variable_inter_covers_latin_digits_punctuation_and_currency() {
        let mut ts = system();
        let sample = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789\
             .,;:!?@#%&*()[]{}<>+-/=\
             \u{20ac}\u{20b9}\u{2013}\u{2014}\u{201c}\u{201d}\u{2018}\u{2019}";
        for weight in [400.0, 500.0, 600.0] {
            let style = TextStyle::new(14.0, weight).family(Family::Named("Inter Variable"));
            let ids = glyph_ids(&mut ts, sample, style);
            assert!(!ids.is_empty(), "weight {weight} drew nothing");
            assert!(
                ids.iter().all(|id| *id != 0),
                "weight {weight} has a missing glyph: {ids:?}"
            );
        }
    }

    /// Swapping the three static Inter faces for the one variable face must not reflow
    /// the UI: at 14 px each weight keeps the old face's advance width within 1%. The
    /// expected widths are `TextSystem::measure` of these samples in Inter Regular,
    /// Medium and SemiBold at base commit 7b593aa9, recorded before the swap.
    #[test]
    fn variable_inter_keeps_the_static_faces_advance_widths() {
        let mut ts = system();
        for (sample, expected) in [
            ("Hamburgefonstiv 1234", [149.703, 151.766, 153.797]),
            ("Meeting notes", [94.406, 95.625, 96.797]),
            (
                "The quick brown fox 0123456789 \u{20ac}\u{20b9}\u{2014}\u{2013}\u{201c}\u{201d}",
                [276.125, 279.391, 282.656],
            ),
        ] {
            for (weight, want) in [400.0, 500.0, 600.0].into_iter().zip(expected) {
                let style = TextStyle::new(14.0, weight).family(Family::Named("Inter Variable"));
                let (width, _) = ts.measure(sample, style, 1.0);
                assert!(
                    (width - want).abs() <= want * 0.01,
                    "{sample:?} at weight {weight}: measured {width}, static face was {want}"
                );
            }
        }
    }

    /// Hindi and Telugu transcript lines must draw letters. Linux has no system fallback
    /// here, so the bundled Noto faces carry them; Windows reads Nirmala UI.
    #[test]
    fn a_hindi_and_a_telugu_line_draw_letters_not_boxes() {
        let mut ts = system();
        for line in [HINDI, TELUGU] {
            let ids = glyph_ids(&mut ts, line, TextStyle::new(14.0, 400.0));
            assert!(!ids.is_empty());
            assert!(
                ids.iter().all(|id| *id != 0),
                "missing glyphs in {line}: {ids:?}"
            );
        }
    }

    /// The detector sees a missing glyph: a code point no font has draws the box (id 0).
    /// Windows falls back to the system's own Indic faces, so the lines above cannot be
    /// made to fail here; this proves the check is not blind.
    #[test]
    fn the_box_detector_sees_a_missing_glyph() {
        let mut ts = system();
        let ids = glyph_ids(&mut ts, "\u{10fffd}", TextStyle::new(14.0, 400.0));
        assert!(ids.contains(&0), "{ids:?}");
    }

    /// Off Windows nothing but the bundled list carries Indic text, so it must name both.
    #[test]
    fn the_non_windows_font_list_carries_both_indic_faces() {
        if cfg!(windows) {
            return;
        }
        assert_eq!(fonts().len(), bundled().len() + 2);
        assert!(SANS.contains("Noto Sans Devanagari") && SANS.contains("Noto Sans Telugu"));
    }

    #[test]
    fn task_status_ink_has_contrast_and_is_distinct_from_preset_accents() {
        let lab = |c: Color| rune_motion::linear_to_oklab(c.r, c.g, c.b);
        for (preset, constructor) in PRESETS {
            for dark in [false, true] {
                let p = component_palette(&constructor(dark));
                let [_, a, b] = lab(p.task_status);
                let [_, accent_a, accent_b] = lab(p.accent);
                assert!(
                    (a - accent_a).hypot(b - accent_b) >= 0.10,
                    "{preset}, dark={dark}"
                );
                for fill in [p.bg, p.card, p.raised, p.chip, p.sel] {
                    assert!(ratio(p.task_status, fill) >= 4.5, "{preset}, dark={dark}");
                }
            }
        }
    }

    /// `top` painted over `base`.
    fn over(base: Color, top: Color) -> Color {
        let a = top.a;
        Color {
            r: base.r * (1.0 - a) + top.r * a,
            g: base.g * (1.0 - a) + top.g * a,
            b: base.b * (1.0 - a) + top.b * a,
            a: 1.0,
        }
    }

    /// Every text token against every fill it is drawn on, in both modes: at least 4.5:1.
    #[test]
    fn text_tokens_keep_four_and_a_half_to_one() {
        let mut failures = Vec::new();
        for ((preset, constructor), dark) in PRESETS
            .into_iter()
            .flat_map(|preset| [false, true].map(|dark| (preset, dark)))
        {
            let tokens = constructor(dark);
            let p = component_palette(&tokens);
            let k = kit(&p);
            // Sidebar popovers use the page surface or raised fill and the page text.
            let plain = [p.bg, p.card, p.raised, p.chip, p.sel, p.hit];
            let side = tokens.sidebar;
            let sidebar_fills = [side.fill, side.quiet_fill, side.selected_fill];
            let rows: Vec<(&str, Color, Vec<Color>)> = vec![
                ("ink", p.ink, plain.to_vec()),
                ("body", p.body, plain.to_vec()),
                ("soft", p.soft, plain.to_vec()),
                ("faint", p.faint, plain.to_vec()),
                ("sidebar ink", side.text.primary, sidebar_fills.to_vec()),
                ("sidebar body", side.text.body, sidebar_fills.to_vec()),
                ("sidebar soft", side.text.secondary, sidebar_fills.to_vec()),
                ("sidebar faint", side.text.tertiary, sidebar_fills.to_vec()),
                ("accent", p.accent, vec![p.bg, p.card, p.raised]),
                ("sidebar accent", side.focus_ring, vec![side.fill]),
                ("link", k.c.text_accent, vec![p.bg, p.card, p.raised]),
                (
                    "sidebar link",
                    side.link.unwrap_or(side.text.primary),
                    sidebar_fills.to_vec(),
                ),
                ("open", p.open, vec![p.bg, p.card, p.raised, p.chip]),
                ("sidebar open", side.open_status, vec![side.fill]),
                ("danger", p.danger, vec![p.bg, p.card, p.raised]),
                ("sidebar danger", side.danger, vec![side.fill]),
                ("ok", p.ok, vec![p.bg, p.card, p.okbg]),
                (
                    "warn",
                    p.warn,
                    vec![p.bg, p.card, p.raised, p.chip, p.warnbg],
                ),
                (
                    "sidebar warn",
                    side.warning,
                    vec![side.fill, side.quiet_fill],
                ),
                ("button ink", p.button_ink, vec![p.button_fill]),
                (
                    "button ink pressed",
                    p.button_ink,
                    vec![over(p.button_fill, p.button_primary_pressed)],
                ),
                (
                    "button ink hover",
                    p.button_ink,
                    vec![over(p.button_fill, p.button_primary_hover)],
                ),
                ("switch knob", p.switch_knob, vec![p.switch_on]),
                ("kit base", k.c.text_base, vec![p.card]),
                ("kit muted", k.c.text_muted, vec![p.card]),
                ("kit faint", k.c.text_faint, vec![p.card]),
                ("kit weak", k.c.text_weak, vec![p.card]),
                ("kit strong", k.c.text_strong, vec![p.card]),
            ];
            for (name, ink, fills) in rows {
                for (i, fill) in fills.into_iter().enumerate() {
                    let r = ratio(ink, fill);
                    if r < 4.5 {
                        failures.push(format!(
                            "{preset} {} {name} on fill {i}: {r:.2}",
                            if dark { "dark" } else { "light" }
                        ));
                    }
                }
            }
        }
        assert!(failures.is_empty(), "below 4.5:1: {failures:#?}");
    }

    #[test]
    fn marks_keep_three_to_one_on_the_page() {
        for dark in [false, true] {
            let p = palette(dark);
            for (name, colour) in [("faint", p.faint), ("mark", p.mark)] {
                let contrast = ratio(colour, p.bg);
                assert!(contrast >= 3.0, "{name}, dark={dark}: {contrast:.2}:1");
            }
        }
    }

    /// The colour rules: the accent is coral, the focus ring clears 3:1 on every surface, the
    /// primary button is the accent, and selection is a grey with no hue.
    #[test]
    fn classic_accent_is_coral_the_primary_button_and_the_ring_and_selection_is_grey() {
        for dark in [false, true] {
            let p = component_palette(&classic::meaning(dark));
            assert_eq!(p.button_fill, p.accent);
            assert!(p.accent.r > p.accent.b * 1.8 && p.accent.r > p.accent.g * 1.4);
            for fill in [p.bg, p.card, p.side, p.sel] {
                assert!(ratio(p.accent, fill) >= 3.0, "ring on a surface");
            }
            // The old selection was blue-tinted (blue above red); the greys here are warm.
            assert!(p.sel.b <= p.sel.r, "selection is blue-tinted");
            assert_ne!(p.sel, p.accent);
        }
    }

    #[test]
    fn olive_accent_is_the_primary_button_and_the_ring_and_selection_is_warm() {
        for (dark, accent, selection) in
            [(false, "#55682a", "#e9e1cf"), (true, "#b7ce64", "#3a3d32")]
        {
            let p = palette(dark);
            assert_eq!(p.accent, hex(accent));
            assert_eq!(p.button_fill, p.accent);
            for fill in [p.bg, p.card, p.side, p.sel] {
                assert!(ratio(p.accent, fill) >= 3.0, "ring on a surface");
            }
            assert_eq!(p.sel, hex(selection));
            assert!(p.sel.b <= p.sel.r, "selection is blue-tinted");
            assert_ne!(p.sel, p.accent);
        }
    }

    #[test]
    fn olive_sidebar_labels_keep_four_and_a_half_to_one() {
        for dark in [false, true] {
            let page = palette(dark);
            let p = sidebar_palette(dark, page);
            let tokens = olive(dark);
            assert_eq!(page.side, tokens.page.quiet_fill);
            assert_eq!(p.side, tokens.sidebar.fill);
            assert_eq!(p.chip, tokens.sidebar.quiet_fill);
            assert_eq!(p.sel, tokens.sidebar.selected_fill);
            assert_eq!(p.line, tokens.sidebar.border_subtle);
            for (ink, expected) in [
                (p.ink, tokens.sidebar.text.primary),
                (p.body, tokens.sidebar.text.body),
                (p.soft, tokens.sidebar.text.secondary),
                (p.faint, tokens.sidebar.text.tertiary),
            ] {
                assert_eq!(ink, expected);
                for fill in [p.side, p.chip, p.sel] {
                    let contrast = ratio(ink, fill);
                    assert!(contrast >= 4.5, "dark={dark}: {contrast:.2}:1");
                }
            }
        }
    }

    #[test]
    fn project_markers_stay_visible_on_every_sidebar_row() {
        use crate::ui::projects_page::project_dot_color;

        let olive = sidebar_palette(false, palette(false));
        assert_eq!(
            sidebar_marker(
                project_dot_color(Some("green"), "alpha", olive),
                false,
                olive
            ),
            hex("#7f9a3c")
        );
        for (_, p) in builtin_palettes() {
            for token in [
                Some("green"),
                Some("amber"),
                Some("red"),
                Some("blue"),
                None,
            ] {
                let ink = project_dot_color(token, "alpha", p);
                let normal = sidebar_marker(ink, false, p);
                let selected = sidebar_marker(ink, true, p);
                assert!(contrast_ratio(normal, p.side) >= 3.0);
                assert!(contrast_ratio(normal, p.chip) >= 3.0);
                assert!(contrast_ratio(selected, p.sel) >= 3.0);
                for side in [ink, Color::WHITE, Color::BLACK] {
                    let custom = Palette {
                        side,
                        chip: mix(side, p.ink, 0.08),
                        ..p
                    };
                    let marker = sidebar_marker(ink, false, custom);
                    assert!(contrast_ratio(marker, side) >= 3.0);
                    assert!(contrast_ratio(marker, custom.chip) >= 3.0);
                }
            }
        }
    }

    #[test]
    fn the_light_sidebar_done_marker_is_visible_and_keeps_a_chosen_colour() {
        let sidebar = sidebar_palette(false, palette(false));
        let contrast = ratio(sidebar.ok, sidebar.side);
        assert!(contrast >= 3.0, "{contrast:.2}:1");

        let (light, dark) = (LightTheme::Olive, DarkTheme::default());
        let mine = [200, 220, 120];
        let overrides = std::collections::BTreeMap::from([(ColourToken::Ok.id().to_owned(), mine)]);
        let page = palette_for_overrides(false, light, dark, None, &overrides);
        let side = sidebar_palette_for_overrides(false, light, dark, None, &overrides, page);
        assert_eq!(side.ok, accent_color(mine));

        for fill in [[127, 154, 60], [255, 255, 255], [20, 24, 16]] {
            let overrides =
                std::collections::BTreeMap::from([(ColourToken::SideBg.id().to_owned(), fill)]);
            let page = palette_for_overrides(false, light, dark, None, &overrides);
            let side = sidebar_palette_for_overrides(false, light, dark, None, &overrides, page);
            let contrast = ratio(side.ok, side.side);
            assert!(contrast >= 3.0, "{fill:?}: {contrast:.2}:1");
        }
    }

    #[test]
    fn dark_olive_sidebar_row_fills_have_contrast() {
        let sidebar = sidebar_palette(true, palette(true));
        for (name, fill, expected, minimum) in [
            ("hover", sidebar.chip, "#353930", 1.26),
            ("selected", sidebar.sel, "#32352c", 1.19),
        ] {
            let contrast = ratio(fill, sidebar.side);
            assert!(contrast >= minimum, "{name}: {contrast:.3}:1");
            assert_eq!(fill, hex(expected), "{name} fill");
        }
    }

    /// The accent is the main action and the focus ring only. Every use of `p.accent` outside
    /// this file sits on a focus ring (its line or the two before it say "focus"); links,
    /// progress, selection and decoration draw in greys.
    #[test]
    fn the_accent_is_used_only_for_focus_rings() {
        fn walk(dir: &std::path::Path, hits: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, hits);
                } else if path.extension().is_some_and(|e| e == "rs")
                    && path.file_name().is_some_and(|n| n != "theme.rs")
                {
                    let text = std::fs::read_to_string(&path).unwrap();
                    let lines: Vec<&str> = text.lines().collect();
                    for (i, line) in lines.iter().enumerate() {
                        let near = &lines[i.saturating_sub(2)..=i];
                        if line.contains("p.accent")
                            && !near.iter().any(|l| l.to_lowercase().contains("focus"))
                        {
                            hits.push(format!("{}:{}: {}", path.display(), i + 1, line.trim()));
                        }
                    }
                }
            }
        }
        let mut hits = Vec::new();
        walk(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ui"),
            &mut hits,
        );
        assert!(hits.is_empty(), "accent outside a focus ring: {hits:#?}");
    }

    /// Small text on a raised surface in dark mode is at least #a9a69f, and the old
    /// #77746d is not a text token any more.
    #[test]
    fn dark_small_text_on_raised_surfaces_is_at_least_a9a69f() {
        let p = palette(true);
        let floor = rune::color::hex("#a9a69f").unwrap().luminance();
        let old = rune::color::hex("#77746d").unwrap().luminance();
        for ink in [p.ink, p.body, p.soft, p.faint] {
            assert!(ink.luminance() >= floor);
            assert_ne!(ink.luminance(), old);
        }
    }

    /// Every person ink reads at 4.5:1 or better on the page and avatar chip fills
    /// in Classic and every built-in preset, in both light and dark modes.
    #[test]
    fn person_inks_keep_four_and_a_half_to_one_in_every_theme() {
        for dark in [false, true] {
            let mut palettes = vec![("Classic", classic_palette(dark))];
            for (name, ctor) in PRESETS {
                palettes.push((name, component_palette(&ctor(dark))));
            }
            for (name, p) in palettes {
                for (i, ink) in p.people.into_iter().enumerate() {
                    for (fill_name, fill) in [("bg", p.bg), ("chip", p.chip)] {
                        let contrast = ratio(ink, fill);
                        assert!(
                            contrast >= 4.5,
                            "{name} dark={dark} person[{i}] on {fill_name} is {contrast:.2}:1"
                        );
                    }
                }
            }
        }
    }
}
