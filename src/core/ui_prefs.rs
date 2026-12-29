//! Window preferences that belong to this installation only, such as whether the sidebar is
//! folded. They live in `local/ui.json`, which the state share's ignore file leaves out, so a
//! preference never travels to another device.
use super::store_io;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sidenote_recorder::capture::audio_source::SourceChoice;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

/// How the Tasks page lays its tasks out. The list stays the default, so a missing key changes
/// nothing for anyone who has not chosen the board.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TasksLayout {
    #[default]
    List,
    Board,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    Light,
    Dark,
    #[default]
    #[serde(other)]
    System,
}

impl ThemeMode {
    pub fn is_dark(self, system_dark: bool) -> bool {
        match self {
            Self::Light => false,
            Self::Dark => true,
            Self::System => system_dark,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryLayout {
    #[default]
    Auto,
    Deck,
    Matrix,
    Ledger,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreset {
    #[default]
    Olive,
    Lime,
    RoseClay,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LightTheme {
    #[default]
    Olive,
    OliveSoft,
    Sage,
    Lime,
    Rose,
}

impl LightTheme {
    pub fn from_legacy(preset: ThemePreset) -> Self {
        match preset {
            ThemePreset::Olive | ThemePreset::Custom => Self::Olive,
            ThemePreset::Lime => Self::Lime,
            ThemePreset::RoseClay => Self::Rose,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DarkTheme {
    #[default]
    OliveCharcoal,
    OliveLayers,
    Charcoal,
    Lime,
    Rose,
}

impl DarkTheme {
    pub fn from_legacy(preset: ThemePreset) -> Self {
        match preset {
            ThemePreset::Olive | ThemePreset::Custom => Self::OliveCharcoal,
            ThemePreset::Lime => Self::Lime,
            ThemePreset::RoseClay => Self::Rose,
        }
    }
}

/// Bundled text font choices for UI copy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppFont {
    #[default]
    Figtree,
    Inter,
}

/// Bundled display font choices for page titles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleFont {
    #[default]
    Fraunces,
    Figtree,
    Inter,
}

/// Solar icon stroke thickness choices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IconLines {
    Thin,
    #[default]
    Regular,
    Bold,
}

/// Reduced-motion preference for animations, waves and menus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MovementMode {
    #[default]
    System,
    On,
    Off,
}

/// List-row height preference for tables and stacked rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowHeight {
    Compact,
    #[default]
    Normal,
    Roomy,
}

impl MovementMode {
    pub fn is_reduced(self, system_reduced: bool) -> bool {
        match self {
            Self::System => system_reduced,
            Self::On => false,
            Self::Off => true,
        }
    }
}

pub const DEFAULT_TEXT_SIZE_TENTHS: u16 = 135;
pub const MIN_TEXT_SIZE_TENTHS: u16 = 115;
pub const MAX_TEXT_SIZE_TENTHS: u16 = 175;

pub const DEFAULT_LINE_HEIGHT_TENTHS: u16 = 16;
pub const MIN_LINE_HEIGHT_TENTHS: u16 = 13;
pub const MAX_LINE_HEIGHT_TENTHS: u16 = 20;

pub const DEFAULT_SIDEBAR_WIDTH: u16 = 204;
pub const MIN_SIDEBAR_WIDTH: u16 = 180;
pub const MAX_SIDEBAR_WIDTH: u16 = 260;

pub const DEFAULT_CORNERS: u16 = 12;
pub const MIN_CORNERS: u16 = 0;
pub const MAX_CORNERS: u16 = 24;

fn default_text_size_tenths() -> u16 {
    DEFAULT_TEXT_SIZE_TENTHS
}

fn default_line_height_tenths() -> u16 {
    DEFAULT_LINE_HEIGHT_TENTHS
}

fn default_sidebar_width() -> u16 {
    DEFAULT_SIDEBAR_WIDTH
}

fn default_corners() -> u16 {
    DEFAULT_CORNERS
}

fn deserialize_bounded_u16<'de, D>(
    deserializer: D,
    min: u16,
    max: u16,
    default: u16,
) -> Result<u16, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    let parsed = value
        .as_u64()
        .and_then(|n| u16::try_from(n).ok())
        .filter(|&n| (min..=max).contains(&n));
    Ok(parsed.unwrap_or(default))
}

fn deserialize_text_size_tenths<'de, D>(deserializer: D) -> Result<u16, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_bounded_u16(
        deserializer,
        MIN_TEXT_SIZE_TENTHS,
        MAX_TEXT_SIZE_TENTHS,
        DEFAULT_TEXT_SIZE_TENTHS,
    )
}

fn deserialize_line_height_tenths<'de, D>(deserializer: D) -> Result<u16, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_bounded_u16(
        deserializer,
        MIN_LINE_HEIGHT_TENTHS,
        MAX_LINE_HEIGHT_TENTHS,
        DEFAULT_LINE_HEIGHT_TENTHS,
    )
}

fn deserialize_sidebar_width<'de, D>(deserializer: D) -> Result<u16, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_bounded_u16(
        deserializer,
        MIN_SIDEBAR_WIDTH,
        MAX_SIDEBAR_WIDTH,
        DEFAULT_SIDEBAR_WIDTH,
    )
}

fn deserialize_corners<'de, D>(deserializer: D) -> Result<u16, D::Error>
where
    D: serde::Deserializer<'de>,
{
    deserialize_bounded_u16(deserializer, MIN_CORNERS, MAX_CORNERS, DEFAULT_CORNERS)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidebarMode {
    #[default]
    Projects,
    Chats,
}

fn deserialize_or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    Ok(serde_json::from_value(serde_json::Value::deserialize(deserializer)?).unwrap_or_default())
}

pub(crate) const MY_THEME_COLOUR_IDS: [&str; 19] = [
    "page_bg",
    "page_card",
    "page_raised",
    "page_chip",
    "page_sel",
    "page_line",
    "text_ink",
    "text_body",
    "text_soft",
    "text_faint",
    "accent_ink",
    "link",
    "side_bg",
    "side_ink",
    "side_soft",
    "side_sel",
    "ok",
    "warn",
    "danger",
];

fn deserialize_colour_overrides<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, [u8; 3]>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let map: serde_json::Map<String, serde_json::Value> = deserialize_or_default(deserializer)?;
    Ok(map
        .into_iter()
        .filter_map(|(id, value)| {
            if !MY_THEME_COLOUR_IDS.contains(&id.as_str()) {
                return None;
            }
            <[u8; 3]>::deserialize(value).ok().map(|rgb| (id, rgb))
        })
        .collect())
}

fn deserialize_people_sides<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, super::people::Side>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let sides = deserialize_or_default(deserializer)?;
    Ok(known_people_sides(&sides))
}

fn known_people_sides(
    sides: &serde_json::Map<String, serde_json::Value>,
) -> BTreeMap<String, super::people::Side> {
    sides
        .iter()
        .filter_map(|(person, value)| {
            super::people::Side::deserialize(value)
                .ok()
                .map(|side| (person.clone(), side))
        })
        .collect()
}

fn deserialize_meeting_thinking<'de, D>(
    deserializer: D,
) -> Result<super::ask_options::Thinking, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let thinking: Option<_> = deserialize_or_default(deserializer)?;
    Ok(thinking.unwrap_or_else(super::ask_options::meeting_thinking_default))
}

fn default_true() -> bool {
    true
}

fn deserialize_or_true<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value: Option<bool> = deserialize_or_default(deserializer)?;
    Ok(value.unwrap_or(true))
}

fn deserialize_meeting_agent<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let agent: Option<_> = deserialize_or_default(deserializer)?;
    Ok(agent.unwrap_or_else(super::ask_options::meeting_agent_default))
}

#[derive(Debug, Default)]
pub struct PrefsBaseline(std::sync::Mutex<Option<serde_json::Value>>);

impl Clone for PrefsBaseline {
    fn clone(&self) -> Self {
        Self(std::sync::Mutex::new(self.0.lock().unwrap().clone()))
    }
}

impl Eq for PrefsBaseline {}

impl PartialEq for PrefsBaseline {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiPrefs {
    #[serde(skip)]
    pub baseline: PrefsBaseline,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub theme_mode: ThemeMode,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub theme_preset: ThemePreset,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub light_theme: Option<LightTheme>,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub dark_theme: Option<DarkTheme>,
    /// RGB channels for the Custom preset, kept when a different preset is selected.
    #[serde(deserialize_with = "deserialize_or_default")]
    pub custom_accent: Option<[u8; 3]>,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub use_my_light_theme: bool,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub use_my_dark_theme: bool,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub my_light_base: Option<LightTheme>,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub my_dark_base: Option<DarkTheme>,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub my_dark_accent: Option<[u8; 3]>,
    #[serde(default, deserialize_with = "deserialize_colour_overrides")]
    pub my_light_colors: BTreeMap<String, [u8; 3]>,
    #[serde(default, deserialize_with = "deserialize_colour_overrides")]
    pub my_dark_colors: BTreeMap<String, [u8; 3]>,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub app_font: AppFont,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub title_font: TitleFont,
    #[serde(
        default = "default_text_size_tenths",
        deserialize_with = "deserialize_text_size_tenths"
    )]
    pub text_size_tenths: u16,
    #[serde(
        default = "default_line_height_tenths",
        deserialize_with = "deserialize_line_height_tenths"
    )]
    pub line_height_tenths: u16,
    #[serde(default = "default_corners", deserialize_with = "deserialize_corners")]
    pub corners: u16,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub row_height: RowHeight,
    #[serde(
        default = "default_sidebar_width",
        deserialize_with = "deserialize_sidebar_width"
    )]
    pub sidebar_width: u16,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub icon_lines: IconLines,
    #[serde(default = "default_true", deserialize_with = "deserialize_or_true")]
    pub shadows_enabled: bool,
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub movement_mode: MovementMode,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub memory_layout: MemoryLayout,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub memory_kind: Option<super::memory::RecordType>,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub memory_pending: bool,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub memory_scope: String,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub memory_project: Option<String>,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub memory_meeting: Option<String>,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub meeting_side_panel_open: bool,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub meeting_summary_templates: std::collections::BTreeMap<String, String>,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub people_since_ms: Option<i64>,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub people_existing_meetings: Option<std::collections::BTreeSet<String>>,
    #[serde(deserialize_with = "deserialize_people_sides")]
    pub people_sides: BTreeMap<String, super::people::Side>,
    #[serde(skip)]
    pub relay_people_base: Option<std::collections::BTreeMap<String, super::people::Side>>,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub show_full_titles: bool,
    /// Task filters belong to this PC. Missing keys keep the first visit on Everyone/Open.
    #[serde(deserialize_with = "deserialize_or_default")]
    pub tasks_mine: bool,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub tasks_include_unassigned: bool,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub tasks_done: super::DoneFilter,
    /// List or board, remembered for this PC only.
    #[serde(deserialize_with = "deserialize_or_default")]
    pub tasks_layout: TasksLayout,
    /// Capture view index: 0 for Blocks, 1 for Filmstrip.
    #[serde(deserialize_with = "deserialize_or_default")]
    pub annotations_view: usize,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub task_titles_notice_seen: bool,
    /// None until the owner folds or opens the sidebar once.
    #[serde(deserialize_with = "deserialize_or_default")]
    pub sidebar_collapsed: Option<bool>,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub settings_nav_hidden: bool,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub sidebar_mode: SidebarMode,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub settings_tabs: std::collections::BTreeMap<String, usize>,
    #[serde(
        default = "super::ask_options::meeting_thinking_default",
        deserialize_with = "deserialize_meeting_thinking"
    )]
    pub ask_meeting_thinking: super::ask_options::Thinking,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub ask_chat_thinking: super::ask_options::Thinking,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub ask_models: std::collections::BTreeMap<String, String>,
    #[serde(deserialize_with = "deserialize_meeting_agent")]
    pub ask_meeting_agent: String,
    #[serde(deserialize_with = "deserialize_or_default")]
    pub ask_meeting_model: Option<String>,
    /// Microphone endpoint ID for the built-in recorder; `None` is the system default.
    #[serde(deserialize_with = "deserialize_or_default")]
    pub recorder_microphone: Option<String>,
    /// Whether the built-in recorder also captures system audio. Missing means yes,
    /// matching a meeting's two tracks; Hex ignores this setting entirely.
    #[serde(default = "default_true", deserialize_with = "deserialize_or_true")]
    pub recorder_system_audio: bool,
    /// Whether a built-in recording in which nobody spoke moves to Deleted notes on Stop.
    #[serde(default = "default_true", deserialize_with = "deserialize_or_true")]
    pub recorder_discard_no_speech: bool,
    /// Which system audio the built-in recorder captures. Malformed or unknown
    /// values decode to all system audio.
    #[serde(deserialize_with = "deserialize_or_default")]
    pub recorder_system_source: SourceChoice,
}

impl Default for UiPrefs {
    fn default() -> Self {
        Self {
            theme_mode: ThemeMode::default(),
            theme_preset: ThemePreset::default(),
            light_theme: None,
            dark_theme: None,
            custom_accent: None,
            use_my_light_theme: false,
            use_my_dark_theme: false,
            my_light_base: None,
            my_dark_base: None,
            my_dark_accent: None,
            my_light_colors: Default::default(),
            my_dark_colors: Default::default(),
            app_font: AppFont::default(),
            title_font: TitleFont::default(),
            text_size_tenths: DEFAULT_TEXT_SIZE_TENTHS,
            line_height_tenths: DEFAULT_LINE_HEIGHT_TENTHS,
            corners: DEFAULT_CORNERS,
            row_height: RowHeight::default(),
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            icon_lines: IconLines::default(),
            shadows_enabled: true,
            movement_mode: MovementMode::default(),
            memory_layout: MemoryLayout::default(),
            memory_kind: None,
            memory_pending: false,
            memory_scope: String::new(),
            memory_project: None,
            memory_meeting: None,
            meeting_side_panel_open: false,
            meeting_summary_templates: Default::default(),
            people_since_ms: None,
            people_existing_meetings: None,
            people_sides: Default::default(),
            relay_people_base: None,
            show_full_titles: false,
            tasks_mine: false,
            tasks_include_unassigned: false,
            tasks_done: Default::default(),
            tasks_layout: Default::default(),
            annotations_view: 0,
            task_titles_notice_seen: false,
            sidebar_collapsed: None,
            settings_nav_hidden: false,
            baseline: Default::default(),
            sidebar_mode: SidebarMode::default(),
            settings_tabs: Default::default(),
            ask_meeting_thinking: super::ask_options::Thinking::Low,
            ask_chat_thinking: super::ask_options::Thinking::Medium,
            ask_models: Default::default(),
            ask_meeting_agent: super::ask_options::meeting_agent_default(),
            ask_meeting_model: None,
            recorder_microphone: None,
            recorder_system_audio: true,
            recorder_discard_no_speech: true,
            recorder_system_source: SourceChoice::All,
        }
    }
}

fn path(root: &Path) -> PathBuf {
    root.join("local").join("ui.json")
}

fn write_prefs(file: &Path, value: &impl Serialize) -> std::io::Result<()> {
    store_io::write_settings(file, value, "ui.json")
}

/// The saved preferences for a writer that holds `ui.lock`. A file cut short or damaged would
/// otherwise refuse every later choice, so it is moved to `ui.json.unreadable` and the write
/// starts again from nothing. A file that could not be opened stays where it is.
fn read_for_edit(file: &Path) -> std::io::Result<serde_json::Map<String, serde_json::Value>> {
    let read = store_io::read::<Option<serde_json::Map<String, serde_json::Value>>>(file);
    match read {
        Ok(saved) => Ok(saved.unwrap_or_default()),
        Err(error) => {
            set_aside(file, &error)?;
            Ok(Default::default())
        }
    }
}

/// Moves preferences that do not parse out of the way; any other read error is returned.
fn set_aside(file: &Path, error: &std::io::Error) -> std::io::Result<()> {
    let malformed = error
        .get_ref()
        .is_some_and(|inner| inner.is::<serde_json::Error>());
    if !malformed {
        return Err(std::io::Error::new(error.kind(), error.to_string()));
    }
    std::fs::rename(file, file.with_extension("json.unreadable"))
}

impl UiPrefs {
    /// A missing or unreadable file is the defaults. A preference is never worth an error.
    pub fn load(root: &Path) -> Self {
        let mut prefs: Self = store_io::read(&path(root)).unwrap_or_default();
        if let Ok(Some(preview)) = super::relay_preview::get(root) {
            let before = serde_json::json!({"sides":prefs.people_sides});
            if let Ok(value) = preview.shared_value("people.json", before) {
                prefs.overlay_relay_people(&value);
            }
        }
        let snapshot = serde_json::to_value(&prefs).ok();
        *prefs.baseline.0.get_mut().unwrap() = snapshot;
        prefs
    }

    fn overlay_relay_people(&mut self, value: &serde_json::Value) {
        if let Some(sides) = value["sides"].as_object() {
            self.people_sides = known_people_sides(sides);
            self.relay_people_base = Some(self.people_sides.clone());
        }
    }

    /// Publish only this person's side delta, preserving other settings and side edits.
    pub fn save_person_side(
        &mut self,
        root: &Path,
        person: &str,
        teams: &super::Teams,
        affiliations: &super::people::Affiliations,
        side: Option<super::people::Side>,
    ) -> std::io::Result<()> {
        let _lock = store_io::lock(&root.join("local/ui.lock"))?;
        let prior = Self::load(root);
        let mut edited = prior.people_sides.clone();
        let canonical = super::people::key(&affiliations.owner_name(person, teams));
        edited.retain(|name, _| {
            super::people::key(&affiliations.owner_name(name, teams)) != canonical
        });
        if let Some(side) = side {
            edited.insert(canonical, side);
        }
        if super::relay_preview::Settings::load(root)?.enabled {
            super::relay_preview::shared::edit(
                root,
                "people.json",
                &serde_json::json!({"sides":prior.people_sides}),
                &serde_json::json!({"sides":edited}),
            )?;
        } else {
            let mut latest = serde_json::Value::Object(read_for_edit(&path(root))?);
            super::config::merge_edits(
                &mut latest,
                &serde_json::json!({"people_sides":prior.people_sides}),
                &serde_json::json!({"people_sides":edited}),
            );
            write_prefs(&path(root), &latest)?;
        }
        if let Some(base) = self.baseline.0.get_mut().unwrap() {
            base["people_sides"] = serde_json::json!(edited);
        }
        self.people_sides = edited;
        self.relay_people_base = prior.relay_people_base.map(|_| self.people_sides.clone());
        Ok(())
    }

    pub fn save(&self, root: &Path) -> std::io::Result<()> {
        let _lock = store_io::lock(&root.join("local/ui.lock"))?;
        let file = path(root);
        let edited = serde_json::to_value(self)?;
        let (latest, prior) = match store_io::read::<serde_json::Value>(&file) {
            Ok(latest) => {
                let prior = Option::<Self>::deserialize(&latest).map_err(std::io::Error::from);
                (latest, prior)
            }
            Err(error) => {
                let _ = set_aside(&file, &error);
                (serde_json::Value::Null, Err(error))
            }
        };
        let relay = super::relay_preview::Settings::load(root)?.enabled;
        let mut saved = edited.clone();
        if relay {
            let prior = prior?.unwrap_or_default();
            let before = self
                .relay_people_base
                .as_ref()
                .unwrap_or(&prior.people_sides);
            super::relay_preview::shared::edit(
                root,
                "people.json",
                &serde_json::json!({"sides":before}),
                &serde_json::json!({"sides":self.people_sides}),
            )?;
            saved["people_sides"] = serde_json::to_value(prior.people_sides)?;
        }
        let mut baseline = self.baseline.0.lock().unwrap();
        const PRESERVED: [&str; 29] = [
            "theme_mode",
            "theme_preset",
            "light_theme",
            "dark_theme",
            "custom_accent",
            "use_my_light_theme",
            "use_my_dark_theme",
            "my_light_base",
            "my_dark_base",
            "my_dark_accent",
            "my_light_colors",
            "my_dark_colors",
            "app_font",
            "title_font",
            "text_size_tenths",
            "line_height_tenths",
            "corners",
            "row_height",
            "sidebar_width",
            "icon_lines",
            "shadows_enabled",
            "movement_mode",
            "memory_layout",
            "sidebar_mode",
            "meeting_side_panel_open",
            "recorder_microphone",
            "recorder_system_audio",
            "recorder_discard_no_speech",
            "recorder_system_source",
        ];
        if latest.is_object() {
            let mut before = match baseline.as_ref() {
                Some(value) => value.clone(),
                None => serde_json::to_value(Self::default())?,
            };
            for key in PRESERVED {
                before[key] = saved[key].clone();
            }
            if relay {
                before["people_sides"] = saved["people_sides"].clone();
            }
            let mut merged = latest;
            super::config::merge_edits(&mut merged, &before, &saved);
            if let Some(fields) = merged.as_object_mut() {
                fields.remove("meeting_tabs");
            }
            saved = merged;
        }
        write_prefs(&file, &saved)?;
        *baseline = Some(edited);
        Ok(())
    }

    /// Device-local shortcut, disabled when missing or invalid.
    pub fn meeting_shortcut(root: &Path) -> Option<String> {
        let prefs = store_io::read::<serde_json::Value>(&path(root)).ok()?;
        let text = prefs.get("meeting_shortcut")?.as_str()?;
        Self::shortcut_keys(text)?;
        Some(text.into())
    }

    pub fn save_meeting_shortcut(root: &Path, value: Option<&str>) -> std::io::Result<()> {
        if value.is_some_and(|text| Self::shortcut_keys(text).is_none()) {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        Self::save_preference(root, "meeting_shortcut", value)
    }

    /// Win32 modifier mask and virtual key for a single non-repeating press.
    /// Refuses keys that every program relies on.
    pub fn shortcut_keys(text: &str) -> Option<(u32, u32)> {
        let text = text.to_ascii_uppercase();
        let mut parts = text.split('+').map(str::trim);
        let key = parts.next_back()?;
        let mut mask = 0;
        for part in parts {
            let bit = match part {
                "ALT" => 1,
                "CTRL" => 2,
                "SHIFT" => 4,
                "WIN" => 8,
                _ => return None,
            };
            if mask & bit != 0 {
                return None;
            }
            mask |= bit;
        }
        let common = match mask {
            1 => matches!(key, "F4" | "SPACE"),
            2 => matches!(key, "C" | "V" | "X" | "Z" | "A" | "S" | "N"),
            _ => false,
        };
        if mask & 11 == 0 || common {
            return None;
        }
        let vk = match key.as_bytes() {
            [k] if k.is_ascii_alphanumeric() => u32::from(*k),
            b"SPACE" => 32,
            [b'F', b'1'..=b'9', ..] => 111 + key[1..].parse::<u32>().ok().filter(|n| *n <= 24)?,
            _ => return None,
        };
        Some((mask | 0x4000, vk))
    }

    pub fn save_theme_mode(root: &Path, mode: ThemeMode) -> std::io::Result<()> {
        Self::save_preference(root, "theme_mode", mode)
    }

    pub fn save_memory_layout(root: &Path, layout: MemoryLayout) -> std::io::Result<()> {
        Self::save_preference(root, "memory_layout", layout)
    }

    pub fn resolved_light_theme(&self) -> LightTheme {
        self.light_theme
            .unwrap_or_else(|| LightTheme::from_legacy(self.theme_preset))
    }

    pub fn resolved_dark_theme(&self) -> DarkTheme {
        self.dark_theme
            .unwrap_or_else(|| DarkTheme::from_legacy(self.theme_preset))
    }

    pub fn save_light_theme(root: &Path, theme: LightTheme) -> std::io::Result<()> {
        Self::save_preference(root, "light_theme", theme)
    }

    pub fn save_dark_theme(root: &Path, theme: DarkTheme) -> std::io::Result<()> {
        Self::save_preference(root, "dark_theme", theme)
    }

    pub fn save_theme_preset(root: &Path, preset: ThemePreset) -> std::io::Result<()> {
        Self::save_preference(root, "theme_preset", preset)
    }

    pub fn save_custom_accent(root: &Path, accent: Option<[u8; 3]>) -> std::io::Result<()> {
        Self::save_preference(root, "custom_accent", accent)
    }

    pub fn has_my_light_theme(&self) -> bool {
        self.my_light_base.is_some()
    }

    pub fn has_my_dark_theme(&self) -> bool {
        self.my_dark_base.is_some()
    }

    pub fn is_my_light_active(&self) -> bool {
        self.use_my_light_theme && self.my_light_base.is_some()
    }

    pub fn is_my_dark_active(&self) -> bool {
        self.use_my_dark_theme && self.my_dark_base.is_some()
    }

    pub fn active_light_accent(&self) -> Option<[u8; 3]> {
        self.is_my_light_active()
            .then_some(self.custom_accent)
            .flatten()
    }

    pub fn active_dark_accent(&self) -> Option<[u8; 3]> {
        self.is_my_dark_active()
            .then_some(self.my_dark_accent)
            .flatten()
    }

    pub fn save_appearance_prefs(root: &Path, prefs: &Self) -> std::io::Result<()> {
        let file = path(root);
        let _lock = store_io::lock(&root.join("local/ui.lock"))?;
        let mut latest = read_for_edit(&file)?;
        latest.extend(Self::appearance_fields(prefs)?);
        write_prefs(&file, &latest)
    }

    pub fn save_appearance_changes(
        root: &Path,
        before: &Self,
        after: &Self,
    ) -> std::io::Result<()> {
        let file = path(root);
        let _lock = store_io::lock(&root.join("local/ui.lock"))?;
        let mut latest = serde_json::Value::Object(read_for_edit(&file)?);
        super::config::merge_edits(
            &mut latest,
            &serde_json::Value::Object(Self::appearance_fields(before)?),
            &serde_json::Value::Object(Self::appearance_fields(after)?),
        );
        write_prefs(&file, &latest)
    }

    fn appearance_fields(
        prefs: &Self,
    ) -> std::io::Result<serde_json::Map<String, serde_json::Value>> {
        Ok([
            ("theme_mode", serde_json::to_value(prefs.theme_mode)?),
            ("light_theme", serde_json::to_value(prefs.light_theme)?),
            ("dark_theme", serde_json::to_value(prefs.dark_theme)?),
            (
                "use_my_light_theme",
                serde_json::to_value(prefs.use_my_light_theme)?,
            ),
            (
                "use_my_dark_theme",
                serde_json::to_value(prefs.use_my_dark_theme)?,
            ),
            ("my_light_base", serde_json::to_value(prefs.my_light_base)?),
            ("my_dark_base", serde_json::to_value(prefs.my_dark_base)?),
            ("custom_accent", serde_json::to_value(prefs.custom_accent)?),
            (
                "my_dark_accent",
                serde_json::to_value(prefs.my_dark_accent)?,
            ),
            (
                "my_light_colors",
                serde_json::to_value(&prefs.my_light_colors)?,
            ),
            (
                "my_dark_colors",
                serde_json::to_value(&prefs.my_dark_colors)?,
            ),
            ("app_font", serde_json::to_value(prefs.app_font)?),
            ("title_font", serde_json::to_value(prefs.title_font)?),
            (
                "text_size_tenths",
                serde_json::to_value(prefs.text_size_tenths)?,
            ),
            (
                "line_height_tenths",
                serde_json::to_value(prefs.line_height_tenths)?,
            ),
            ("corners", serde_json::to_value(prefs.corners)?),
            ("row_height", serde_json::to_value(prefs.row_height)?),
            ("sidebar_width", serde_json::to_value(prefs.sidebar_width)?),
            ("icon_lines", serde_json::to_value(prefs.icon_lines)?),
            (
                "shadows_enabled",
                serde_json::to_value(prefs.shadows_enabled)?,
            ),
            ("movement_mode", serde_json::to_value(prefs.movement_mode)?),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect())
    }

    pub fn save_settings_nav_hidden(root: &Path, hidden: bool) -> std::io::Result<()> {
        Self::save_preference(root, "settings_nav_hidden", hidden)
    }

    pub fn save_sidebar_mode(root: &Path, mode: SidebarMode) -> std::io::Result<()> {
        Self::save_preference(root, "sidebar_mode", mode)
    }

    pub fn save_meeting_side_panel_open(root: &Path, open: bool) -> std::io::Result<()> {
        Self::save_preference(root, "meeting_side_panel_open", open)
    }

    pub fn save_recorder_microphone(
        root: &Path,
        microphone: Option<String>,
    ) -> std::io::Result<()> {
        Self::save_preference(root, "recorder_microphone", microphone)
    }

    pub fn save_recorder_system_audio(root: &Path, system_audio: bool) -> std::io::Result<()> {
        Self::save_preference(root, "recorder_system_audio", system_audio)
    }

    pub fn save_recorder_discard_no_speech(root: &Path, discard: bool) -> std::io::Result<()> {
        Self::save_preference(root, "recorder_discard_no_speech", discard)
    }

    pub fn save_recorder_system_source(
        root: &Path,
        system_source: SourceChoice,
    ) -> std::io::Result<()> {
        Self::save_preference(root, "recorder_system_source", system_source)
    }

    fn save_preference(root: &Path, key: &str, value: impl Serialize) -> std::io::Result<()> {
        let file = path(root);
        let _lock = store_io::lock(&root.join("local/ui.lock"))?;
        let mut latest = read_for_edit(&file)?;
        latest.insert(key.into(), serde_json::to_value(value)?);
        write_prefs(&file, &latest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_is_local_optional_and_non_repeating() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(UiPrefs::meeting_shortcut(root), None);
        for bad in [
            "",
            "Shift+M",
            "Alt",
            "M",
            "Ctrl+Alt",
            "Win+Win+B",
            "Alt+F25",
            "Alt+F4",
            "Alt+Space",
            "Ctrl+C",
            "Ctrl+V",
            "Ctrl+X",
            "Ctrl+Z",
            "Ctrl+A",
            "Ctrl+S",
            "Ctrl+N",
        ] {
            assert_eq!(UiPrefs::shortcut_keys(bad), None);
            assert!(UiPrefs::save_meeting_shortcut(root, Some(bad)).is_err());
        }
        assert_eq!(UiPrefs::shortcut_keys("ctrl+Shift+n"), Some((0x4006, 78)));
        assert_eq!(UiPrefs::shortcut_keys("Win+F10"), Some((0x4008, 121)));
        UiPrefs::save_meeting_shortcut(root, Some("Alt+M")).unwrap();
        assert_eq!(UiPrefs::meeting_shortcut(root).as_deref(), Some("Alt+M"));
        UiPrefs::save_meeting_shortcut(root, None).unwrap();
        assert_eq!(UiPrefs::meeting_shortcut(root), None);
        for bad in [
            r#"{"meeting_shortcut":42}"#,
            r#"{"meeting_shortcut":"Ctrl+C"}"#,
            "{",
        ] {
            std::fs::write(path(root), bad).unwrap();
            assert_eq!(UiPrefs::meeting_shortcut(root), None);
        }
    }

    #[test]
    fn saving_legacy_preferences_drops_only_the_retired_meeting_tabs_key() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        store_io::write(
            &path(root),
            &serde_json::json!({
                "meeting_tabs": true,
                "show_full_titles": true,
                "unknown_setting": 7
            }),
        )
        .unwrap();

        let prefs = UiPrefs::load(root);
        assert!(prefs.show_full_titles);
        prefs.save(root).unwrap();

        let saved: serde_json::Value = store_io::read(&path(root)).unwrap();
        assert!(saved.get("meeting_tabs").is_none());
        assert_eq!(saved["unknown_setting"], 7);
        assert!(UiPrefs::load(root).show_full_titles);
    }

    #[test]
    fn meeting_side_panel_defaults_closed_and_round_trips_without_losing_other_prefs() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        assert!(!UiPrefs::load(root).meeting_side_panel_open);

        store_io::write(
            &path(root),
            &serde_json::json!({"show_full_titles": true, "unknown_setting": 7}),
        )
        .unwrap();
        let old = UiPrefs::load(root);
        assert!(!old.meeting_side_panel_open);
        assert!(old.show_full_titles);

        let mut stale = UiPrefs::load(root);
        UiPrefs::save_meeting_side_panel_open(root, true).unwrap();
        let saved: serde_json::Value = store_io::read(&path(root)).unwrap();
        assert_eq!(saved["meeting_side_panel_open"], true);
        assert_eq!(saved["show_full_titles"], true);
        assert_eq!(saved["unknown_setting"], 7);
        assert!(UiPrefs::load(root).meeting_side_panel_open);

        stale.show_full_titles = false;
        stale.save(root).unwrap();
        let reloaded = UiPrefs::load(root);
        assert!(reloaded.meeting_side_panel_open);
        assert!(!reloaded.show_full_titles);

        UiPrefs::save_meeting_side_panel_open(root, false).unwrap();
        assert!(!UiPrefs::load(root).meeting_side_panel_open);

        store_io::write(
            &path(root),
            &serde_json::json!({"meeting_side_panel_open": "yes", "show_full_titles": true}),
        )
        .unwrap();
        let malformed = UiPrefs::load(root);
        assert!(!malformed.meeting_side_panel_open);
        assert!(malformed.show_full_titles);
    }

    #[test]
    fn view_preferences_default_with_no_file_or_old_fields() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(UiPrefs::load(root.path()), UiPrefs::default());

        store_io::write(
            &path(root.path()),
            &serde_json::json!({"show_full_titles": true}),
        )
        .unwrap();
        let old = UiPrefs::load(root.path());
        assert_eq!(old.memory_layout, MemoryLayout::Auto);
        assert_eq!(old.theme_preset, ThemePreset::Olive);
        assert_eq!(old.custom_accent, None);
        assert_eq!(old.sidebar_mode, SidebarMode::Projects);
        assert!(old.show_full_titles);
    }

    #[test]
    fn view_preferences_round_trip_each_choice() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        for (layout, stored) in [
            (MemoryLayout::Auto, "auto"),
            (MemoryLayout::Deck, "deck"),
            (MemoryLayout::Matrix, "matrix"),
            (MemoryLayout::Ledger, "ledger"),
        ] {
            UiPrefs::save_memory_layout(root, layout).unwrap();
            assert_eq!(UiPrefs::load(root).memory_layout, layout);
            let saved: serde_json::Value = store_io::read(&path(root)).unwrap();
            assert_eq!(saved["memory_layout"], stored);
        }
        for (preset, stored) in [
            (ThemePreset::Olive, "olive"),
            (ThemePreset::Lime, "lime"),
            (ThemePreset::RoseClay, "rose_clay"),
            (ThemePreset::Custom, "custom"),
        ] {
            UiPrefs::save_theme_preset(root, preset).unwrap();
            assert_eq!(UiPrefs::load(root).theme_preset, preset);
            let saved: serde_json::Value = store_io::read(&path(root)).unwrap();
            assert_eq!(saved["theme_preset"], stored);
        }
        for (mode, stored) in [
            (SidebarMode::Projects, "projects"),
            (SidebarMode::Chats, "chats"),
        ] {
            UiPrefs::save_sidebar_mode(root, mode).unwrap();
            assert_eq!(UiPrefs::load(root).sidebar_mode, mode);
            let saved: serde_json::Value = store_io::read(&path(root)).unwrap();
            assert_eq!(saved["sidebar_mode"], stored);
        }
        for accent in [Some([0, 128, 255]), None] {
            UiPrefs::save_custom_accent(root, accent).unwrap();
            assert_eq!(UiPrefs::load(root).custom_accent, accent);
            let saved: serde_json::Value = store_io::read(&path(root)).unwrap();
            assert_eq!(saved["custom_accent"], serde_json::json!(accent));
        }
    }

    #[test]
    fn unreadable_view_values_default_individually_and_survive_other_saves() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let file = path(root);
        let original = serde_json::json!({
            "memory_layout": "future_layout",
            "theme_preset": "future_preset",
            "custom_accent": [0, 128, 256],
            "sidebar_mode": "future_sidebar",
            "show_full_titles": true,
        });
        store_io::write(&file, &original).unwrap();
        let mut prefs = UiPrefs::load(root);
        assert_eq!(prefs.memory_layout, MemoryLayout::Auto);
        assert_eq!(prefs.theme_preset, ThemePreset::Olive);
        assert_eq!(prefs.custom_accent, None);
        assert_eq!(prefs.sidebar_mode, SidebarMode::Projects);
        assert!(prefs.show_full_titles);

        UiPrefs::save_sidebar_mode(root, SidebarMode::Chats).unwrap();
        let mut expected = original;
        expected["sidebar_mode"] = serde_json::json!("chats");
        let saved: serde_json::Value = store_io::read(&file).unwrap();
        assert_eq!(saved, expected);

        prefs.show_full_titles = false;
        prefs.save(root).unwrap();
        let saved: serde_json::Value = store_io::read(&file).unwrap();
        for key in [
            "memory_layout",
            "theme_preset",
            "custom_accent",
            "sidebar_mode",
        ] {
            assert_eq!(saved[key], expected[key]);
        }
        assert_eq!(saved["show_full_titles"], false);
    }

    #[test]
    fn stale_writers_merge_views_and_keep_future_values() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        store_io::write(
            &path(root),
            &serde_json::json!({"theme_mode":"future","extra":7}),
        )
        .unwrap();
        let mut first = UiPrefs::load(root);
        let mut second = UiPrefs::load(root);
        first.tasks_layout = TasksLayout::Board;
        first.sidebar_collapsed = Some(true);
        first.settings_tabs.insert("Amber".into(), 1);
        first.save(root).unwrap();
        second.show_full_titles = true;
        second.sidebar_collapsed = Some(false);
        second.settings_tabs.insert("Birch".into(), 2);
        second.save(root).unwrap();
        first.tasks_mine = true;
        first.save(root).unwrap();
        let saved = UiPrefs::load(root);
        assert_eq!(saved.tasks_layout, TasksLayout::Board);
        assert!(saved.show_full_titles && saved.tasks_mine);
        assert_eq!(saved.sidebar_collapsed, Some(false));
        assert_eq!(saved.settings_tabs["Amber"], 1);
        assert_eq!(saved.settings_tabs["Birch"], 2);
        let raw: serde_json::Value = store_io::read(&path(root)).unwrap();
        assert_eq!(raw["theme_mode"], "future");
        assert_eq!(raw["extra"], 7);
    }

    #[test]
    fn failed_snapshot_save_keeps_file_and_pending_edit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        store_io::write(&path(root), &serde_json::json!({"extra":7})).unwrap();
        let before = std::fs::read(path(root)).unwrap();
        let mut prefs = UiPrefs::load(root);
        prefs.show_full_titles = true;
        let lock = root.join("local/ui.lock");
        std::fs::create_dir(&lock).unwrap();
        assert!(prefs.save(root).is_err());
        assert_eq!(std::fs::read(path(root)).unwrap(), before);
        std::fs::remove_dir(lock).unwrap();
        prefs.save(root).unwrap();
        assert!(UiPrefs::load(root).show_full_titles);
    }

    #[test]
    fn interleaved_view_and_snapshot_saves_keep_other_edits() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        UiPrefs::save_memory_layout(root, MemoryLayout::Deck).unwrap();
        let mut stale = UiPrefs::load(root);

        UiPrefs::save_custom_accent(root, Some([36, 92, 181])).unwrap();
        UiPrefs::save_sidebar_mode(root, SidebarMode::Chats).unwrap();
        UiPrefs::save_theme_preset(root, ThemePreset::Lime).unwrap();
        UiPrefs::save_memory_layout(root, MemoryLayout::Ledger).unwrap();
        stale.show_full_titles = true;
        stale.save(root).unwrap();

        let restored = UiPrefs::load(root);
        assert_eq!(restored.memory_layout, MemoryLayout::Ledger);
        assert_eq!(restored.theme_preset, ThemePreset::Lime);
        assert_eq!(restored.custom_accent, Some([36, 92, 181]));
        assert_eq!(restored.sidebar_mode, SidebarMode::Chats);
        assert!(restored.show_full_titles);
    }

    #[test]
    fn theme_mode_defaults_for_old_and_future_preferences() {
        for json in [
            r#"{"show_full_titles":true}"#,
            r#"{"show_full_titles":true,"theme_mode":"future-mode"}"#,
        ] {
            let prefs: UiPrefs = serde_json::from_str(json).unwrap();
            assert_eq!(prefs.theme_mode, ThemeMode::System);
            assert!(prefs.show_full_titles);
        }
    }

    #[test]
    fn saving_theme_mode_merges_only_its_key() {
        let root = tempfile::tempdir().unwrap();
        let file = path(root.path());
        let mut original = serde_json::json!({
            "show_full_titles": true,
            "unknown_setting": 42,
            "people_sides": {"guest person": "external"},
        });
        store_io::write(&file, &original).unwrap();
        let mut stale = UiPrefs::load(root.path());
        let relay = root.path().join("local/relay/settings.json");
        let sharing = serde_json::json!({"enabled": true});
        store_io::write(&relay, &sharing).unwrap();
        for (mode, value) in [
            (ThemeMode::Light, "light"),
            (ThemeMode::Dark, "dark"),
            (ThemeMode::System, "system"),
        ] {
            UiPrefs::save_theme_mode(root.path(), mode).unwrap();
            original["theme_mode"] = serde_json::json!(value);
            let saved: serde_json::Value = store_io::read(&file).unwrap();
            assert_eq!(saved, original);
        }
        let relay_settings: serde_json::Value = store_io::read(&relay).unwrap();
        assert_eq!(relay_settings, sharing);
        assert_eq!(
            std::fs::read_dir(relay.parent().unwrap()).unwrap().count(),
            1
        );

        std::fs::remove_file(relay).unwrap();
        UiPrefs::save_theme_mode(root.path(), ThemeMode::Dark).unwrap();
        stale.show_full_titles = false;
        stale.save(root.path()).unwrap();
        let restored = UiPrefs::load(root.path());
        assert_eq!(restored.theme_mode, ThemeMode::Dark);
        assert!(!restored.show_full_titles);
    }

    #[test]
    fn unrelated_save_keeps_the_snapshot_theme_when_ui_prefs_cannot_be_loaded() {
        let root = tempfile::tempdir().unwrap();
        let file = path(root.path());
        UiPrefs::save_theme_mode(root.path(), ThemeMode::Dark).unwrap();
        let mut prefs = UiPrefs::load(root.path());
        assert_eq!(prefs.theme_mode, ThemeMode::Dark);
        prefs.show_full_titles = true;

        for prior in [Some("{"), None] {
            match prior {
                Some(json) => std::fs::write(&file, json).unwrap(),
                None => std::fs::remove_file(&file).unwrap(),
            }
            prefs.save(root.path()).unwrap();
            let saved = UiPrefs::load(root.path());
            assert_eq!(saved.theme_mode, ThemeMode::Dark);
            assert!(saved.show_full_titles);
        }
    }

    #[test]
    fn a_damaged_file_is_set_aside_and_choices_save_again() {
        for damaged in ["", "{\"theme_mode\":\"da", "[]"] {
            let root = tempfile::tempdir().unwrap();
            let file = path(root.path());
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, damaged).unwrap();

            UiPrefs::save_theme_mode(root.path(), ThemeMode::Dark).unwrap();
            UiPrefs::save_memory_layout(root.path(), MemoryLayout::Deck).unwrap();

            let saved = UiPrefs::load(root.path());
            assert_eq!(saved.theme_mode, ThemeMode::Dark, "{damaged:?}");
            assert_eq!(saved.memory_layout, MemoryLayout::Deck, "{damaged:?}");
            let kept = std::fs::read_to_string(file.with_extension("json.unreadable")).unwrap();
            assert_eq!(kept, damaged);
        }
    }

    #[test]
    fn a_file_that_cannot_be_opened_is_not_set_aside() {
        let root = tempfile::tempdir().unwrap();
        let file = path(root.path());
        std::fs::create_dir_all(&file).unwrap();
        assert!(UiPrefs::save_theme_mode(root.path(), ThemeMode::Dark).is_err());
        assert!(file.is_dir());
        assert!(!file.with_extension("json.unreadable").exists());
    }

    #[test]
    fn confirm_and_reset_merge_only_the_person_side() {
        let root = tempfile::tempdir().unwrap();
        let path = path(root.path());
        store_io::write(&path, &serde_json::json!({"show_full_titles":true,"unknown_setting":42,"people_sides":{"guest person":"external"}})).unwrap();
        let mut prefs = UiPrefs::load(root.path());
        prefs
            .save_person_side(
                root.path(),
                "Avery",
                &super::super::Teams::default(),
                &super::super::people::Affiliations::default(),
                Some(super::super::people::Side::OurTeam),
            )
            .unwrap();
        assert_eq!(
            UiPrefs::load(root.path()).people_sides["avery"],
            super::super::people::Side::OurTeam
        );
        prefs
            .save_person_side(
                root.path(),
                "Avery",
                &super::super::Teams::default(),
                &super::super::people::Affiliations::default(),
                None,
            )
            .unwrap();
        let saved: serde_json::Value = store_io::read(&path).unwrap();
        assert!(saved["people_sides"].get("avery").is_none());
        assert_eq!(saved["people_sides"]["guest person"], "external");
        assert_eq!(saved["unknown_setting"], 42);
        assert_eq!(saved["show_full_titles"], true);
    }

    #[test]
    fn reset_person_side_clears_knowledge_base_alias_entry() {
        let root = tempfile::tempdir().unwrap();
        let teams = super::super::Teams::default();
        let affiliations = super::super::people::Affiliations::with_roster(
            &super::super::Config::default(),
            "| Person | Role | Aliases |\n|---|---|---|\n| Avery Reed | Engineer | Avery R |",
        );
        let mut prefs = UiPrefs::load(root.path());
        prefs
            .save_person_side(
                root.path(),
                "Avery R",
                &teams,
                &affiliations,
                Some(super::super::people::Side::External),
            )
            .unwrap();
        assert_eq!(
            UiPrefs::load(root.path()).people_sides["avery reed"],
            super::super::people::Side::External
        );
        let mut seeded = UiPrefs::load(root.path());
        seeded.people_sides.remove("avery reed");
        seeded
            .people_sides
            .insert("avery r".into(), super::super::people::Side::External);
        store_io::write(&path(root.path()), &seeded).unwrap();
        let mut prefs = UiPrefs::load(root.path());
        prefs
            .save_person_side(root.path(), "Avery Reed", &teams, &affiliations, None)
            .unwrap();
        let reloaded = UiPrefs::load(root.path());
        assert!(!reloaded.people_sides.contains_key("avery r"));
        assert!(!reloaded.people_sides.contains_key("avery reed"));
    }

    #[test]
    fn memory_filters_round_trip_and_leave_old_settings_intact() {
        let mut prefs: UiPrefs =
            serde_json::from_str(r#"{"show_full_titles":true,"settings_tabs":{"Meetings":1}}"#)
                .unwrap();
        assert!(prefs.memory_kind.is_none() && prefs.memory_project.is_none());
        assert!(!prefs.memory_pending);
        prefs.memory_kind = Some(super::super::memory::RecordType::Person);
        prefs.memory_project = Some("Synthetic workshop".into());
        prefs.memory_scope = "review".into();
        prefs.memory_meeting = Some("synthetic-meeting".into());
        let restored: UiPrefs =
            serde_json::from_slice(&serde_json::to_vec(&prefs).unwrap()).unwrap();
        assert_eq!(prefs, restored);
        assert!(restored.show_full_titles);
        assert_eq!(restored.settings_tabs["Meetings"], 1);
    }

    #[test]
    fn unknown_memory_kind_keeps_other_preferences_on_load_and_save() {
        use super::super::memory::RecordType;

        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        store_io::write(
            &path(root),
            &serde_json::json!({
                "memory_kind": "future_kind",
                "memory_pending": true,
                "show_full_titles": true,
            }),
        )
        .unwrap();

        let mut prefs = UiPrefs::load(root);
        assert!(prefs.memory_pending);
        assert!(prefs.show_full_titles);
        assert_eq!(prefs.memory_kind, None);

        prefs.memory_kind = Some(RecordType::Person);
        prefs.save(root).unwrap();

        let saved = UiPrefs::load(root);
        assert!(saved.memory_pending);
        assert!(saved.show_full_titles);
        assert_eq!(saved.memory_kind, Some(RecordType::Person));
    }

    #[test]
    fn unknown_task_and_ask_choices_use_each_preference_default() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let expected = UiPrefs {
            show_full_titles: true,
            ..UiPrefs::default()
        };
        for key in [
            "tasks_done",
            "tasks_layout",
            "ask_meeting_thinking",
            "ask_chat_thinking",
        ] {
            store_io::write(
                &path(root),
                &serde_json::json!({(key): "future_value", "show_full_titles": true}),
            )
            .unwrap();
            assert_eq!(UiPrefs::load(root), expected, "{key}");
        }
    }

    #[test]
    fn unknown_person_side_keeps_recognized_sides_and_other_preferences() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        store_io::write(
            &path(root),
            &serde_json::json!({
                "people_sides": {"avery": "our_team", "unknown": "future_side"},
                "show_full_titles": true,
            }),
        )
        .unwrap();

        let prefs = UiPrefs::load(root);
        assert!(prefs.show_full_titles);
        assert_eq!(
            prefs.people_sides,
            BTreeMap::from([("avery".into(), super::super::people::Side::OurTeam)])
        );
    }

    fn write_malformed_preferences(root: &Path, meeting_id: &str) -> UiPrefs {
        use super::super::{DoneFilter, ask_options::Thinking, memory::RecordType, people::Side};
        use serde_json::json;

        let expected = UiPrefs {
            theme_mode: ThemeMode::Dark,
            theme_preset: ThemePreset::Custom,
            custom_accent: Some([12, 34, 56]),
            memory_layout: MemoryLayout::Deck,
            memory_kind: Some(RecordType::Person),
            memory_meeting: Some(meeting_id.into()),
            meeting_summary_templates: BTreeMap::from([(meeting_id.into(), "synthetic".into())]),
            people_since_ms: Some(42),
            people_existing_meetings: Some([meeting_id.into()].into()),
            people_sides: BTreeMap::from([("fixture analyst".into(), Side::OurTeam)]),
            show_full_titles: true,
            tasks_mine: true,
            tasks_include_unassigned: true,
            tasks_done: DoneFilter::All,
            tasks_layout: TasksLayout::Board,
            task_titles_notice_seen: true,
            sidebar_collapsed: Some(true),
            sidebar_mode: SidebarMode::Chats,
            ask_meeting_thinking: Thinking::High,
            ask_chat_thinking: Thinking::Low,
            ask_models: BTreeMap::from([("Codex".into(), "synthetic-chat-model".into())]),
            ask_meeting_model: Some("synthetic-meeting-model".into()),
            ..UiPrefs::default()
        };
        let mut fixture = serde_json::to_value(&expected).unwrap();
        fixture["memory_pending"] = json!("true");
        fixture["memory_scope"] = json!(42);
        fixture["memory_project"] = json!([]);
        fixture["settings_tabs"] = json!({"Meetings": "first"});
        fixture["annotations_view"] = json!(-1);
        fixture["ask_meeting_agent"] = serde_json::Value::Null;
        store_io::write(&path(root), &fixture).unwrap();
        expected
    }

    #[test]
    fn malformed_preferences_load_with_individual_defaults() {
        let root = tempfile::tempdir().unwrap();
        let expected = write_malformed_preferences(root.path(), "prefs-820-load");
        assert_eq!(UiPrefs::load(root.path()), expected);
    }

    #[test]
    fn saving_malformed_preferences_preserves_valid_values() {
        let root = tempfile::tempdir().unwrap();
        let mut expected = write_malformed_preferences(root.path(), "prefs-820-save");
        let mut prefs = UiPrefs::load(root.path());
        prefs.theme_mode = ThemeMode::Light;
        prefs.tasks_mine = false;
        prefs.save(root.path()).unwrap();

        expected.tasks_mine = false;
        assert_eq!(UiPrefs::load(root.path()), expected);
    }

    #[test]
    fn unknown_relay_person_side_keeps_recognized_sides() -> anyhow::Result<()> {
        use super::super::{people::Side, relay_preview::shared};
        use serde_json::{Value, json};

        let root = tempfile::tempdir()?;
        store_io::write(
            &path(root.path()),
            &json!({"people_sides": {"prefs-820-local": "external"}}),
        )?;
        let mut prefs = UiPrefs::load(root.path());
        let before = json!({"sides": prefs.people_sides});
        let relay = json!({"sides": {
            "prefs-820-relay-avery": "our_team",
            "prefs-820-relay-bailey": "external",
            "prefs-820-relay-future": "future_side",
        }});
        let mut doc = automerge::Automerge::new();
        shared::apply(
            &mut doc,
            "people.json",
            &Value::Null,
            &relay,
            "Synthetic PC",
            "prefs-820-relay-device",
            true,
        )?;
        prefs.overlay_relay_people(&shared::project(&doc, "people.json", before)?);

        let expected = BTreeMap::from([
            ("prefs-820-relay-avery".into(), Side::OurTeam),
            ("prefs-820-relay-bailey".into(), Side::External),
        ]);
        assert_eq!(prefs.people_sides, expected);
        assert_eq!(prefs.relay_people_base, Some(expected));
        Ok(())
    }

    #[test]
    fn task_filters_default_to_everyone_and_round_trip_with_existing_keys() {
        let mut prefs: UiPrefs =
            serde_json::from_str(r#"{"show_full_titles":true,"settings_tabs":{"Meetings":1}}"#)
                .unwrap();
        assert!(prefs.meeting_summary_templates.is_empty());
        assert_eq!(prefs.people_since_ms, None);
        assert_eq!(prefs.people_existing_meetings, None);
        assert!(prefs.people_sides.is_empty());
        assert!(!prefs.tasks_mine);
        assert!(!prefs.tasks_include_unassigned);
        assert_eq!(prefs.tasks_done, super::super::DoneFilter::Open);
        prefs.tasks_mine = true;
        prefs.tasks_include_unassigned = true;
        prefs.tasks_done = super::super::DoneFilter::All;
        let restored: UiPrefs =
            serde_json::from_slice(&serde_json::to_vec(&prefs).unwrap()).unwrap();
        assert_eq!(restored, prefs);
        assert!(restored.show_full_titles);
        assert_eq!(restored.settings_tabs["Meetings"], 1);
    }
    #[test]
    fn tasks_layout_defaults_to_list_and_round_trips_beside_old_keys() {
        let mut prefs: UiPrefs =
            serde_json::from_str(r#"{"show_full_titles":true,"tasks_mine":true}"#).unwrap();
        assert_eq!(prefs.tasks_layout, TasksLayout::List);
        prefs.tasks_layout = TasksLayout::Board;
        let text = serde_json::to_string(&prefs).unwrap();
        assert!(text.contains(r#""tasks_layout":"board""#));
        let restored: UiPrefs = serde_json::from_str(&text).unwrap();
        assert_eq!(restored.tasks_layout, TasksLayout::Board);
        assert!(restored.show_full_titles && restored.tasks_mine);
    }
    #[test]
    fn settings_tabs_round_trip_without_changing_existing_preferences() {
        let mut prefs: UiPrefs = serde_json::from_str(
            r#"{"show_full_titles":true,"task_titles_notice_seen":true,"sidebar_collapsed":false}"#,
        )
        .unwrap();
        assert!(prefs.settings_tabs.is_empty());
        assert_eq!(
            prefs.ask_meeting_thinking,
            super::super::ask_options::Thinking::Low
        );
        assert_eq!(
            prefs.ask_chat_thinking,
            super::super::ask_options::Thinking::Medium
        );
        prefs.ask_chat_thinking = super::super::ask_options::Thinking::High;
        prefs
            .ask_models
            .insert("Codex".into(), "chosen-model".into());
        prefs.settings_tabs.insert("Meetings".into(), 1);
        prefs.settings_tabs.insert("AI helpers".into(), 2);
        let round_trip: UiPrefs =
            serde_json::from_slice(&serde_json::to_vec(&prefs).unwrap()).unwrap();
        assert_eq!(round_trip, prefs);
        assert!(round_trip.show_full_titles && round_trip.task_titles_notice_seen);
        assert_eq!(round_trip.sidebar_collapsed, Some(false));
    }
    #[test]
    fn recorder_preferences_default_and_round_trip() {
        let mut prefs: UiPrefs = serde_json::from_str(r#"{"show_full_titles":true}"#).unwrap();
        assert_eq!(prefs.recorder_microphone, None);
        assert!(prefs.recorder_system_audio);
        assert_eq!(prefs.recorder_system_source, SourceChoice::All);
        prefs.recorder_microphone = Some("mic-1".into());
        prefs.recorder_system_audio = false;
        prefs.recorder_system_source = SourceChoice::App {
            id: "ms-teams.exe".into(),
            name: "Microsoft Teams".into(),
        };
        let text = serde_json::to_string(&prefs).unwrap();
        assert!(text.contains(r#""recorder_microphone":"mic-1""#), "{text}");
        assert!(text.contains(r#""recorder_system_audio":false"#), "{text}");
        let restored: UiPrefs = serde_json::from_str(&text).unwrap();
        assert_eq!(restored, prefs);
        let unknown: UiPrefs = serde_json::from_str(
            r#"{"recorder_system_audio":"x","recorder_discard_no_speech":"x"}"#,
        )
        .unwrap();
        assert!(unknown.recorder_system_audio && unknown.recorder_discard_no_speech);
        let malformed: UiPrefs =
            serde_json::from_str(r#"{"recorder_system_source":{"future":true}}"#).unwrap();
        assert_eq!(malformed.recorder_system_source, SourceChoice::All);
    }
    #[test]
    fn a_saved_recorder_choice_from_an_older_version_is_ignored() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let old = serde_json::json!({
            "recorder_choice": "native",
            "recorder_microphone": "mic-4",
            "recorder_system_audio": false,
            "show_full_titles": true
        });
        store_io::write(&path(root), &old).unwrap();
        let prefs = UiPrefs::load(root);
        assert_eq!(prefs.recorder_microphone.as_deref(), Some("mic-4"));
        assert!(!prefs.recorder_system_audio);
        assert!(prefs.show_full_titles);
        let future: UiPrefs =
            serde_json::from_str(r#"{"recorder_choice":"future","show_full_titles":true}"#)
                .unwrap();
        assert!(future.show_full_titles);
        UiPrefs::save_recorder_microphone(root, Some("mic-5".into())).unwrap();
        let prefs = UiPrefs::load(root);
        assert_eq!(prefs.recorder_microphone.as_deref(), Some("mic-5"));
        assert!(!prefs.recorder_system_audio);
    }
    #[test]
    fn recorder_preferences_save_by_key_beside_other_settings() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        UiPrefs::save_recorder_microphone(root, Some("mic-9".into())).unwrap();
        UiPrefs::save_recorder_system_audio(root, false).unwrap();
        assert!(UiPrefs::load(root).recorder_discard_no_speech);
        UiPrefs::save_recorder_discard_no_speech(root, false).unwrap();
        UiPrefs::save_recorder_system_source(
            root,
            SourceChoice::App {
                id: "chrome.exe".into(),
                name: "Chrome".into(),
            },
        )
        .unwrap();
        let prefs = UiPrefs::load(root);
        assert!(!prefs.recorder_discard_no_speech);
        assert_eq!(prefs.recorder_microphone.as_deref(), Some("mic-9"));
        assert!(!prefs.recorder_system_audio);
        assert_eq!(
            prefs.recorder_system_source,
            SourceChoice::App {
                id: "chrome.exe".into(),
                name: "Chrome".into(),
            }
        );
        let saved: serde_json::Value = store_io::read(&path(root)).unwrap();
        assert_eq!(saved["recorder_microphone"], "mic-9");
        assert_eq!(saved["recorder_system_audio"], false);
        assert_eq!(
            saved["recorder_system_source"],
            serde_json::json!({"app":{"id":"chrome.exe","name":"Chrome"}})
        );
    }

    #[test]
    fn light_and_dark_theme_choices_round_trip_and_migrate_legacy_presets() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();

        for (legacy, expected_light, expected_dark) in [
            ("olive", LightTheme::Olive, DarkTheme::OliveCharcoal),
            ("lime", LightTheme::Lime, DarkTheme::Lime),
            ("rose_clay", LightTheme::Rose, DarkTheme::Rose),
            ("custom", LightTheme::Olive, DarkTheme::OliveCharcoal),
        ] {
            store_io::write(
                &path(root),
                &serde_json::json!({"theme_preset": legacy, "show_full_titles": true}),
            )
            .unwrap();
            let loaded = UiPrefs::load(root);
            assert_eq!(loaded.resolved_light_theme(), expected_light, "{legacy}");
            assert_eq!(loaded.resolved_dark_theme(), expected_dark, "{legacy}");
            assert!(loaded.show_full_titles);
        }

        for (theme, stored) in [
            (LightTheme::Olive, "olive"),
            (LightTheme::OliveSoft, "olive_soft"),
            (LightTheme::Sage, "sage"),
            (LightTheme::Lime, "lime"),
            (LightTheme::Rose, "rose"),
        ] {
            UiPrefs::save_light_theme(root, theme).unwrap();
            assert_eq!(UiPrefs::load(root).resolved_light_theme(), theme);
            let saved: serde_json::Value = store_io::read(&path(root)).unwrap();
            assert_eq!(saved["light_theme"], stored);
        }

        for (theme, stored) in [
            (DarkTheme::OliveCharcoal, "olive_charcoal"),
            (DarkTheme::OliveLayers, "olive_layers"),
            (DarkTheme::Charcoal, "charcoal"),
            (DarkTheme::Lime, "lime"),
            (DarkTheme::Rose, "rose"),
        ] {
            UiPrefs::save_dark_theme(root, theme).unwrap();
            assert_eq!(UiPrefs::load(root).resolved_dark_theme(), theme);
            let saved: serde_json::Value = store_io::read(&path(root)).unwrap();
            assert_eq!(saved["dark_theme"], stored);
        }
    }

    #[test]
    fn unknown_light_and_dark_theme_values_fall_back_without_losing_other_settings() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let file = path(root);
        let original = serde_json::json!({
            "light_theme": "future_light",
            "dark_theme": "future_dark",
            "show_full_titles": true,
            "unknown_setting": 7,
        });
        store_io::write(&file, &original).unwrap();

        let mut loaded = UiPrefs::load(root);
        assert_eq!(loaded.light_theme, None);
        assert_eq!(loaded.dark_theme, None);
        assert_eq!(loaded.resolved_light_theme(), LightTheme::Olive);
        assert_eq!(loaded.resolved_dark_theme(), DarkTheme::OliveCharcoal);
        assert!(loaded.show_full_titles);

        loaded.show_full_titles = false;
        loaded.save(root).unwrap();
        let saved: serde_json::Value = store_io::read(&file).unwrap();
        assert_eq!(saved["light_theme"], "future_light");
        assert_eq!(saved["dark_theme"], "future_dark");
        assert_eq!(saved["show_full_titles"], false);
    }

    #[test]
    fn save_preserves_unknown_top_level_keys_across_repeated_saves() {
        let root = tempfile::tempdir().unwrap();
        let file = path(root.path());
        let future_object = serde_json::json!({
            "enabled": true,
            "nested": [1, "two"],
        });
        let original = serde_json::json!({
            "show_full_titles": true,
            "future_scalar": "kept-value",
            "future_object": future_object,
        });
        store_io::write(&file, &original).unwrap();

        let mut prefs = UiPrefs::load(root.path());
        prefs.show_full_titles = false;
        prefs.save(root.path()).unwrap();

        let first: serde_json::Value = store_io::read(&file).unwrap();
        assert_eq!(first["show_full_titles"], false);
        assert_eq!(first["future_scalar"], "kept-value");
        assert_eq!(first["future_object"], future_object);

        prefs.tasks_mine = true;
        prefs.save(root.path()).unwrap();

        let second: serde_json::Value = store_io::read(&file).unwrap();
        assert_eq!(second["show_full_titles"], false);
        assert_eq!(second["tasks_mine"], true);
        assert_eq!(second["future_scalar"], "kept-value");
        assert_eq!(second["future_object"], future_object);
    }

    #[test]
    fn save_keeps_cleared_known_optional_settings_cleared() {
        let root = tempfile::tempdir().unwrap();
        let file = path(root.path());
        store_io::write(
            &file,
            &serde_json::json!({
                "sidebar_collapsed": true,
                "ask_meeting_model": "chosen-model",
                "future_flag": 42,
            }),
        )
        .unwrap();

        let mut prefs = UiPrefs::load(root.path());
        assert_eq!(prefs.sidebar_collapsed, Some(true));
        assert_eq!(prefs.ask_meeting_model.as_deref(), Some("chosen-model"));

        prefs.sidebar_collapsed = None;
        prefs.ask_meeting_model = None;
        prefs.save(root.path()).unwrap();

        let reloaded = UiPrefs::load(root.path());
        assert_eq!(reloaded.sidebar_collapsed, None);
        assert_eq!(reloaded.ask_meeting_model, None);
        let saved: serde_json::Value = store_io::read(&file).unwrap();
        assert!(saved["sidebar_collapsed"].is_null());
        assert!(saved["ask_meeting_model"].is_null());
        assert_eq!(saved["future_flag"], 42);
    }

    #[test]
    fn save_sets_aside_malformed_file_and_leaves_unopenable_path() {
        let root = tempfile::tempdir().unwrap();
        let file = path(root.path());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{").unwrap();

        let prefs = UiPrefs {
            show_full_titles: true,
            ..UiPrefs::default()
        };
        prefs.save(root.path()).unwrap();

        assert!(UiPrefs::load(root.path()).show_full_titles);
        assert_eq!(
            std::fs::read_to_string(file.with_extension("json.unreadable")).unwrap(),
            "{"
        );

        let blocked = tempfile::tempdir().unwrap();
        let blocked_file = path(blocked.path());
        std::fs::create_dir_all(&blocked_file).unwrap();
        assert!(prefs.save(blocked.path()).is_err());
        assert!(blocked_file.is_dir());
        assert!(!blocked_file.with_extension("json.unreadable").exists());
    }

    #[test]
    fn my_theme_defaults_for_old_files_and_keeps_other_settings_on_save() {
        let root = tempfile::tempdir().unwrap();
        let file = path(root.path());
        store_io::write(
            &file,
            &serde_json::json!({
                "light_theme": "sage",
                "dark_theme": "charcoal",
                "show_full_titles": true,
                "future_flag": "kept",
            }),
        )
        .unwrap();

        let old = UiPrefs::load(root.path());
        assert!(!old.use_my_light_theme);
        assert!(!old.use_my_dark_theme);
        assert_eq!(old.my_light_base, None);
        assert_eq!(old.my_dark_base, None);
        assert_eq!(old.my_dark_accent, None);
        assert!(!old.is_my_light_active());
        assert!(!old.is_my_dark_active());

        let mut updated = old;
        updated.use_my_light_theme = true;
        updated.my_light_base = Some(LightTheme::Sage);
        updated.custom_accent = Some([18, 52, 86]);
        UiPrefs::save_appearance_prefs(root.path(), &updated).unwrap();

        let reloaded = UiPrefs::load(root.path());
        assert!(reloaded.is_my_light_active());
        assert_eq!(reloaded.my_light_base, Some(LightTheme::Sage));
        assert_eq!(reloaded.active_light_accent(), Some([18, 52, 86]));
        assert!(!reloaded.is_my_dark_active());
        assert_eq!(reloaded.active_dark_accent(), None);
        assert!(reloaded.show_full_titles);

        let saved: serde_json::Value = store_io::read(&file).unwrap();
        assert_eq!(saved["light_theme"], "sage");
        assert_eq!(saved["dark_theme"], "charcoal");
        assert_eq!(saved["future_flag"], "kept");
        assert_eq!(saved["show_full_titles"], true);
    }

    #[test]
    fn my_theme_fields_stay_separate_for_light_and_dark_and_survive_stale_save() {
        let root = tempfile::tempdir().unwrap();
        let mut stale = UiPrefs::load(root.path());

        let mut prefs = UiPrefs::load(root.path());
        prefs.light_theme = Some(LightTheme::Rose);
        prefs.dark_theme = Some(DarkTheme::OliveLayers);
        prefs.use_my_light_theme = true;
        prefs.my_light_base = Some(LightTheme::Rose);
        prefs.custom_accent = Some([10, 20, 30]);
        prefs.use_my_dark_theme = false;
        prefs.my_dark_base = Some(DarkTheme::OliveLayers);
        prefs.my_dark_accent = Some([200, 210, 120]);
        UiPrefs::save_appearance_prefs(root.path(), &prefs).unwrap();

        stale.show_full_titles = true;
        stale.save(root.path()).unwrap();

        let reloaded = UiPrefs::load(root.path());
        assert!(reloaded.show_full_titles);
        assert!(reloaded.is_my_light_active());
        assert_eq!(reloaded.active_light_accent(), Some([10, 20, 30]));
        assert!(reloaded.has_my_dark_theme());
        assert!(!reloaded.is_my_dark_active());
        assert_eq!(reloaded.my_dark_accent, Some([200, 210, 120]));
    }
    #[test]
    fn my_theme_colours_ignore_unknown_ids_and_bad_values_and_keep_light_dark_apart() {
        let root = tempfile::tempdir().unwrap();
        let file = path(root.path());
        store_io::write(
            &file,
            &serde_json::json!({
                "show_full_titles": true,
                "future_setting": "kept",
                "my_light_colors": {
                    "page_bg": [240, 235, 225],
                    "accent": [1, 2, 3],
                    "unknown_token": [10, 20, 30],
                    "text_ink": [0, 128, 256],
                    "ok": "#2e7a1f",
                    "warn": [1, 2],
                    "danger": null
                },
                "my_dark_colors": {
                    "side_bg": [20, 24, 18],
                    "not_a_token": [40, 50, 60]
                }
            }),
        )
        .unwrap();

        let loaded = UiPrefs::load(root.path());
        assert!(loaded.show_full_titles);
        assert_eq!(
            loaded.my_light_colors,
            BTreeMap::from([("page_bg".into(), [240, 235, 225])])
        );
        assert_eq!(
            loaded.my_dark_colors,
            BTreeMap::from([("side_bg".into(), [20, 24, 18])])
        );

        let mut stale = loaded.clone();
        let mut updated = loaded;
        updated
            .my_light_colors
            .insert("page_card".into(), [255, 250, 240]);
        updated
            .my_dark_colors
            .insert("danger".into(), [244, 161, 154]);
        UiPrefs::save_appearance_prefs(root.path(), &updated).unwrap();

        stale.show_full_titles = false;
        stale.save(root.path()).unwrap();

        let reloaded = UiPrefs::load(root.path());
        assert!(!reloaded.show_full_titles);
        assert_eq!(reloaded.my_light_colors, updated.my_light_colors);
        assert_eq!(reloaded.my_dark_colors, updated.my_dark_colors);
        let saved: serde_json::Value = store_io::read(&file).unwrap();
        assert_eq!(saved["future_setting"], "kept");
    }

    #[test]
    fn look_shape_defaults_round_trip_and_invalid_values_fall_back() {
        let root = tempfile::tempdir().unwrap();
        let file = path(root.path());
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();

        let defaults = UiPrefs::default();
        assert_eq!(defaults.app_font, AppFont::Figtree);
        assert_eq!(defaults.title_font, TitleFont::Fraunces);
        assert_eq!(defaults.text_size_tenths, DEFAULT_TEXT_SIZE_TENTHS);
        assert_eq!(defaults.line_height_tenths, DEFAULT_LINE_HEIGHT_TENTHS);
        assert_eq!(defaults.corners, DEFAULT_CORNERS);
        assert_eq!(defaults.row_height, RowHeight::Normal);
        assert_eq!(defaults.sidebar_width, DEFAULT_SIDEBAR_WIDTH);
        assert_eq!(defaults.icon_lines, IconLines::Regular);
        assert!(defaults.shadows_enabled);
        assert_eq!(defaults.movement_mode, MovementMode::System);
        assert!(!MovementMode::System.is_reduced(false));
        assert!(MovementMode::System.is_reduced(true));
        assert!(!MovementMode::On.is_reduced(true));
        assert!(MovementMode::Off.is_reduced(false));

        std::fs::write(&file, r#"{"show_full_titles":true,"future_key":42}"#).unwrap();
        let old = UiPrefs::load(root.path());
        assert!(old.show_full_titles);
        assert_eq!(old.app_font, AppFont::Figtree);
        assert_eq!(old.title_font, TitleFont::Fraunces);
        assert_eq!(old.text_size_tenths, DEFAULT_TEXT_SIZE_TENTHS);
        assert_eq!(old.line_height_tenths, DEFAULT_LINE_HEIGHT_TENTHS);
        assert_eq!(old.corners, DEFAULT_CORNERS);
        assert_eq!(old.row_height, RowHeight::Normal);
        assert_eq!(old.sidebar_width, DEFAULT_SIDEBAR_WIDTH);
        assert_eq!(old.icon_lines, IconLines::Regular);
        assert!(old.shadows_enabled);
        assert_eq!(old.movement_mode, MovementMode::System);

        std::fs::write(
            &file,
            r#"{"show_full_titles":true,"app_font":"comic","title_font":99,"text_size_tenths":999,"line_height_tenths":2,"corners":99,"row_height":"giant","sidebar_width":100,"icon_lines":"huge","shadows_enabled":"no","movement_mode":"warp","future_key":42}"#,
        )
        .unwrap();
        let bad = UiPrefs::load(root.path());
        assert!(bad.show_full_titles);
        assert_eq!(bad.app_font, AppFont::Figtree);
        assert_eq!(bad.title_font, TitleFont::Fraunces);
        assert_eq!(bad.text_size_tenths, DEFAULT_TEXT_SIZE_TENTHS);
        assert_eq!(bad.line_height_tenths, DEFAULT_LINE_HEIGHT_TENTHS);
        assert_eq!(bad.corners, DEFAULT_CORNERS);
        assert_eq!(bad.row_height, RowHeight::Normal);
        assert_eq!(bad.sidebar_width, DEFAULT_SIDEBAR_WIDTH);
        assert_eq!(bad.icon_lines, IconLines::Regular);
        assert!(bad.shadows_enabled);
        assert_eq!(bad.movement_mode, MovementMode::System);

        for raw in [
            r#"{"corners":-2}"#,
            r#"{"corners":25}"#,
            r#"{"corners":"round"}"#,
            r#"{"corners":null}"#,
            r#"{"row_height":123}"#,
            r#"{"row_height":null}"#,
        ] {
            std::fs::write(&file, raw).unwrap();
            let invalid = UiPrefs::load(root.path());
            assert_eq!(invalid.corners, DEFAULT_CORNERS, "{raw}");
            assert_eq!(invalid.row_height, RowHeight::Normal, "{raw}");
        }

        std::fs::write(&file, r#"{"sidebar_width":300}"#).unwrap();
        let too_large = UiPrefs::load(root.path());
        assert_eq!(too_large.sidebar_width, DEFAULT_SIDEBAR_WIDTH);

        std::fs::write(&file, r#"{"sidebar_width":"wide"}"#).unwrap();
        let bad_type = UiPrefs::load(root.path());
        assert_eq!(bad_type.sidebar_width, DEFAULT_SIDEBAR_WIDTH);

        std::fs::write(&file, r#"{"show_full_titles":true,"future_key":42}"#).unwrap();
        let mut custom = UiPrefs::load(root.path());
        custom.app_font = AppFont::Inter;
        custom.title_font = TitleFont::Figtree;
        custom.text_size_tenths = 155;
        custom.line_height_tenths = 18;
        custom.corners = 20;
        custom.row_height = RowHeight::Roomy;
        custom.sidebar_width = 228;
        custom.icon_lines = IconLines::Bold;
        custom.shadows_enabled = false;
        custom.movement_mode = MovementMode::Off;
        UiPrefs::save_appearance_prefs(root.path(), &custom).unwrap();

        let mut stale = UiPrefs::load(root.path());
        stale.show_full_titles = false;
        stale.app_font = AppFont::Figtree;
        stale.corners = 4;
        stale.row_height = RowHeight::Compact;
        stale.sidebar_width = 184;
        stale.save(root.path()).unwrap();

        let reloaded = UiPrefs::load(root.path());
        assert!(!reloaded.show_full_titles);
        assert_eq!(reloaded.app_font, AppFont::Inter);
        assert_eq!(reloaded.title_font, TitleFont::Figtree);
        assert_eq!(reloaded.text_size_tenths, 155);
        assert_eq!(reloaded.line_height_tenths, 18);
        assert_eq!(reloaded.corners, 20);
        assert_eq!(reloaded.row_height, RowHeight::Roomy);
        assert_eq!(reloaded.sidebar_width, 228);
        assert_eq!(reloaded.icon_lines, IconLines::Bold);
        assert!(!reloaded.shadows_enabled);
        assert_eq!(reloaded.movement_mode, MovementMode::Off);
        let raw: serde_json::Value = store_io::read(&file).unwrap();
        assert_eq!(raw["future_key"], 42);
    }

    #[test]
    fn appearance_prefs_save_theme_and_look_together_and_keep_other_keys() {
        let root = tempfile::tempdir().unwrap();
        let file = path(root.path());
        store_io::write(
            &file,
            &serde_json::json!({
                "show_full_titles": true,
                "memory_layout": "deck",
                "future_flag": "kept-from-newer-version",
                "light_theme": "olive",
                "app_font": "figtree",
            }),
        )
        .unwrap();

        let stale = UiPrefs::load(root.path());
        let updated = UiPrefs {
            theme_mode: ThemeMode::Dark,
            light_theme: Some(LightTheme::Rose),
            dark_theme: Some(DarkTheme::OliveLayers),
            use_my_light_theme: true,
            my_light_base: Some(LightTheme::Rose),
            custom_accent: Some([12, 34, 56]),
            app_font: AppFont::Inter,
            title_font: TitleFont::Figtree,
            text_size_tenths: 155,
            line_height_tenths: 18,
            corners: 20,
            row_height: RowHeight::Roomy,
            sidebar_width: 228,
            icon_lines: IconLines::Bold,
            shadows_enabled: false,
            movement_mode: MovementMode::Off,
            ..UiPrefs::default()
        };
        UiPrefs::save_appearance_prefs(root.path(), &updated).unwrap();

        let saved: serde_json::Value = store_io::read(&file).unwrap();
        assert_eq!(saved["theme_mode"], "dark");
        assert_eq!(saved["light_theme"], "rose");
        assert_eq!(saved["dark_theme"], "olive_layers");
        assert_eq!(saved["use_my_light_theme"], true);
        assert_eq!(saved["my_light_base"], "rose");
        assert_eq!(saved["custom_accent"], serde_json::json!([12, 34, 56]));
        assert_eq!(saved["app_font"], "inter");
        assert_eq!(saved["title_font"], "figtree");
        assert_eq!(saved["text_size_tenths"], 155);
        assert_eq!(saved["line_height_tenths"], 18);
        assert_eq!(saved["corners"], 20);
        assert_eq!(saved["row_height"], "roomy");
        assert_eq!(saved["sidebar_width"], 228);
        assert_eq!(saved["icon_lines"], "bold");
        assert_eq!(saved["shadows_enabled"], false);
        assert_eq!(saved["movement_mode"], "off");
        assert_eq!(saved["show_full_titles"], true);
        assert_eq!(saved["memory_layout"], "deck");
        assert_eq!(saved["future_flag"], "kept-from-newer-version");

        let mut stale_edit = stale;
        stale_edit.show_full_titles = false;
        stale_edit.save(root.path()).unwrap();

        let reloaded = UiPrefs::load(root.path());
        assert!(!reloaded.show_full_titles);
        assert_eq!(reloaded.memory_layout, MemoryLayout::Deck);
        assert_eq!(reloaded.theme_mode, ThemeMode::Dark);
        assert_eq!(reloaded.light_theme, Some(LightTheme::Rose));
        assert_eq!(reloaded.dark_theme, Some(DarkTheme::OliveLayers));
        assert_eq!(reloaded.app_font, AppFont::Inter);
        assert_eq!(reloaded.title_font, TitleFont::Figtree);
        assert_eq!(reloaded.text_size_tenths, 155);
        assert_eq!(reloaded.line_height_tenths, 18);
        assert_eq!(reloaded.icon_lines, IconLines::Bold);
        assert!(!reloaded.shadows_enabled);
        assert_eq!(reloaded.movement_mode, MovementMode::Off);
        let after_stale: serde_json::Value = store_io::read(&file).unwrap();
        assert_eq!(after_stale["future_flag"], "kept-from-newer-version");
    }

    #[test]
    fn appearance_prefs_failed_save_leaves_old_file_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let file = path(root.path());
        let initial = UiPrefs {
            light_theme: Some(LightTheme::Sage),
            app_font: AppFont::Figtree,
            text_size_tenths: 135,
            ..UiPrefs::default()
        };
        UiPrefs::save_appearance_prefs(root.path(), &initial).unwrap();
        let before = std::fs::read(&file).unwrap();

        let lock = root.path().join("local/ui.lock");
        let _ = std::fs::remove_file(&lock);
        std::fs::create_dir_all(&lock).unwrap();

        let next = UiPrefs {
            light_theme: Some(LightTheme::Rose),
            app_font: AppFont::Inter,
            text_size_tenths: 160,
            sidebar_width: 240,
            ..UiPrefs::default()
        };
        assert!(UiPrefs::save_appearance_prefs(root.path(), &next).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn parent_sync_failure_after_rename_counts_as_saved_for_ui_prefs() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let file = path(root);

        let initial = UiPrefs {
            light_theme: Some(LightTheme::Sage),
            theme_mode: ThemeMode::Light,
            ..UiPrefs::default()
        };
        UiPrefs::save_appearance_prefs(root, &initial).unwrap();

        let fail_sync = || {
            store_io::REPLACE_PARENT_SYNC.set(Some(Box::new(|_| {
                Err(std::io::Error::from_raw_os_error(libc::EIO))
            })));
        };

        let mut updated = initial;
        updated.light_theme = Some(LightTheme::Rose);
        fail_sync();
        UiPrefs::save_appearance_prefs(root, &updated).unwrap();
        assert!(store_io::REPLACE_PARENT_SYNC.take().is_none());
        assert_eq!(UiPrefs::load(root).light_theme, Some(LightTheme::Rose));

        fail_sync();
        UiPrefs::save_theme_mode(root, ThemeMode::Dark).unwrap();
        assert!(store_io::REPLACE_PARENT_SYNC.take().is_none());
        assert_eq!(UiPrefs::load(root).theme_mode, ThemeMode::Dark);

        let mut snapshot = UiPrefs::load(root);
        snapshot.show_full_titles = true;
        fail_sync();
        snapshot.save(root).unwrap();
        assert!(store_io::REPLACE_PARENT_SYNC.take().is_none());
        assert!(UiPrefs::load(root).show_full_titles);

        fail_sync();
        snapshot
            .save_person_side(
                root,
                "Avery",
                &super::super::Teams::default(),
                &super::super::people::Affiliations::default(),
                Some(super::super::people::Side::OurTeam),
            )
            .unwrap();
        assert!(store_io::REPLACE_PARENT_SYNC.take().is_none());
        let saved: serde_json::Value = store_io::read(&file).unwrap();
        assert_eq!(saved["people_sides"]["avery"], "our_team");
    }
}
