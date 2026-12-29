//! Settings layout and destinations. Hex keys are routed, never renamed or migrated.
use super::*;
use crate::ui::kit::line_input::LineInput;
use crate::ui::{
    ai_notes, cards, icons, import,
    kit::{
        motion,
        nav_item::{ICON_SLOT, NavItemState, ROW_GAP, ROW_PAD, nav_item},
        segmented::{SegmentedVariant, segment, segment_label, segmented_track},
        tokens::{Elevation, Radius, Size, Space, corner},
    },
    nav, tasks,
    widgets::ButtonDisabled,
};
use rune_kit::TextArea;
use sidenote::core::{
    CHANNEL, Channel, Feature as AppFeature, TaskGrouping, TasksLayout, UiPrefs, Who,
};
use std::collections::BTreeMap;

mod agents;
mod appearance;
pub(in crate::ui) use appearance::{ThemeFileMsg, theme_file_event};
mod colour_picker;
mod colours;
mod engine;
#[cfg(windows)]
mod host;
mod look_shape;
mod people;
mod recorder_words;
mod registry;

pub(in crate::ui) const DRAWER_AT: f32 = 600.0;
const PAGE_COLUMN: f32 = 700.0;

#[derive(Default)]
pub struct Settings {
    pub navigation_open: bool,
    /// The settings list is folded away in a window wide enough to show it.
    pub nav_hidden: bool,
    pub last_tabs: BTreeMap<String, usize>,
    back: Option<ReturnTo>,
    /// The pages whose links led here. Back goes through them before it leaves Settings.
    linked_from: Vec<LinkedFrom>,
    /// Where to put the page back to, and the frames left to do it in.
    restore_scroll: Option<(f32, u8)>,
    /// The selected tab changed and may lie outside a narrow window's tab track.
    reveal_tab: bool,
    tab_into_result: bool,
    pub advanced: HashSet<&'static str>,
    pub highlighted: Option<(String, Instant)>,
    pub highlight_clock: Option<(Instant, f64)>,
    pub saved: Option<Instant>,
    theme_mode_save_failed: bool,
    pub model_query: TextEdit,
    pub language_query: TextEdit,
    pub model_recommended: bool,
    pub relay: sidenote::core::relay_preview::Settings,
    pub relay_address: TextEdit,
    pub relay_error: Option<String>,
    pub device_name: TextEdit,
    pub device_name_error: Option<String>,
    kb_fields: [TextEdit; 5],
    kb_base: Option<sidenote::core::Config>,
    kb_error: Option<String>,
    kb_open: bool,
    pub recorder_microphones: Vec<(String, String)>,
    pub recorder_microphones_loaded: bool,
    pub recorder_apps: Vec<sidenote_recorder::capture::audio_source::SourceEntry>,
    pub recorder_apps_loaded: bool,
    pub recorder_apps_loading: bool,
    engine: engine::Engine,
    #[cfg(windows)]
    speech_host: host::Form,
    appearance: appearance::AppearanceUi,
    people: people::PeopleUi,
    recorder_words: recorder_words::RecorderWordsUi,
}

struct ReturnTo {
    page: nav::Page,
    selected: Option<String>,
    filter: nav::Filter,
    live: bool,
    meeting_tab: crate::ui::meeting::Tab,
    meeting_return: Option<crate::ui::MeetingReturn>,
    scroll: Option<(OriginScroll, [f32; 2])>,
}
/// The scroll area Settings was opened from, and the tab it showed for a meeting.
type OriginScroll = (&'static str, Option<crate::ui::meeting::Tab>);
struct LinkedFrom {
    page: Page,
    tab: usize,
    offset: f32,
}
pub(super) fn remember_back(s: &mut State) {
    s.hex.shell.linked_from.clear();
    if s.on_hex() {
        return;
    }
    s.hex.shell.back = Some(ReturnTo {
        page: s.page(),
        selected: s.selected.clone(),
        filter: s.filter.clone(),
        live: s.live_open,
        meeting_tab: s.meeting_tab,
        meeting_return: s.meeting_return.take(),
        scroll: None,
    });
}

fn origin_scroll(s: &State) -> Option<OriginScroll> {
    if s.page() != nav::Page::Meetings || s.on_live() {
        return None;
    }
    if s.selected.is_none() {
        return Some(("list-scroll", None));
    }
    let tab = crate::ui::meeting::main_tab(s, s.current()?);
    Some(("meeting-scroll", Some(tab)))
}

/// Opens Settings with `open`, so Back returns to where the Notes list or meeting was scrolled.
pub(in crate::ui) fn open_from_page(s: &mut State, tx: &mut Tx, open: impl FnOnce(&mut State)) {
    let origin = origin_scroll(s);
    open(s);
    if let Some(origin) = origin {
        tx.read_scroll_offset(origin.0, move |s: &mut State, pos, _| {
            if let Some(back) = &mut s.hex.shell.back {
                back.scroll = pos.map(|pos| (origin, pos.offset));
            }
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    General,
    Meetings,
    Prompts,
    Experimental,
    Tasks,
    /// Search destination in the main sidebar.
    People,
    Hex,
    Helpers,
    ConnectedApps,
    Appearance,
    Sync,
    Privacy,
    Updates,
    Diagnostics,
}
impl Page {
    const ALL: [Self; 14] = [
        Self::General,
        Self::Meetings,
        Self::People,
        Self::Prompts,
        Self::Tasks,
        Self::Helpers,
        Self::ConnectedApps,
        Self::Hex,
        Self::Sync,
        Self::Appearance,
        Self::Privacy,
        Self::Updates,
        Self::Diagnostics,
        Self::Experimental,
    ];
    fn subtitle(self) -> Option<&'static str> {
        match self {
            Self::Helpers => Some("The agents Sidenote uses to answer and write your notes"),
            Self::Appearance => Some("Changes show straight away. Ctrl+Z takes back the last one."),
            Self::Hex => Some("How Sidenote records and transcribes meetings on this PC"),
            Self::People => Some("How Sidenote tells our team from everyone else"),
            _ => None,
        }
    }
    fn group(self) -> &'static str {
        match self {
            Self::General | Self::Meetings | Self::Prompts | Self::People => "You and meetings",
            Self::Tasks => "Your work",
            Self::Helpers | Self::ConnectedApps => "Ask and agents",
            Self::Hex | Self::Appearance | Self::Sync => "This PC",
            Self::Privacy | Self::Updates | Self::Diagnostics | Self::Experimental => {
                "Data and maintenance"
            }
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Meetings => "Meetings",
            Self::Prompts => "Prompt library",
            Self::Experimental => Section::Experimental.name(),
            Self::Tasks => "Tasks",
            Self::People => "People",
            Self::Hex => "Recording",
            Self::Helpers => "Models and agents",
            Self::ConnectedApps => "Connected apps",
            Self::Appearance => "Appearance and startup",
            Self::Sync => "Sync",
            Self::Privacy => "Privacy and data",
            Self::Updates => "Updates",
            Self::Diagnostics => "Diagnostics",
        }
    }
    fn visible(self, channel: Channel) -> bool {
        channel == Channel::Dev || !matches!(self, Self::Sync | Self::ConnectedApps)
    }
    fn shown(self, s: &State) -> bool {
        match self {
            Self::People => s.config.features.people,
            Self::Tasks => s.config.features.tasks,
            _ => true,
        }
    }
    pub(in crate::ui) fn tabs(self) -> &'static [&'static str] {
        match self {
            Self::People => &["Our team", "External"],
            Self::Meetings => &["Summaries", "Daily check"],
            Self::Hex => &["Engine", "Microphone", "Call apps", "Meeting recording"],
            Self::Helpers => &["Agents", "Speech model"],
            Self::Appearance => &["Theme", "Colours", "Text and shape"],
            _ => &[],
        }
    }
    fn section(self, tab: usize) -> Section {
        match self {
            Self::General => Section::Identity,
            Self::Meetings => match tab {
                1 => Section::Features,
                _ => Section::AiNotes,
            },
            Self::Prompts => Section::PromptLibrary,
            Self::Experimental => Section::Experimental,
            Self::Tasks => Section::Tasks,
            Self::People => Section::Teams,
            Self::Hex => match tab {
                1 => Section::Dictation,
                2 => Section::Shortcuts,
                3 => Section::Meetings,
                _ => Section::MeetingEngine,
            },
            Self::Helpers => match tab {
                1 => Section::MeetingModels,
                2 => Section::HelpersAdvanced,
                _ => Section::Connect,
            },
            Self::ConnectedApps => Section::ConnectedApps,
            Self::Appearance => match tab {
                1 => Section::Colours,
                2 => Section::TextAndShape,
                _ => Section::General,
            },
            Self::Sync => Section::Sync,
            Self::Privacy => Section::Privacy,
            Self::Updates => Section::Updates,
            Self::Diagnostics => Section::Diagnostics,
        }
    }
    fn icon(self) -> &'static rune::Icon {
        match self {
            Self::General => icons::GENERAL,
            Self::Meetings => &icons::MEETINGS,
            Self::Prompts => &icons::PROMPTS,
            Self::Experimental => &icons::FLASK,
            Self::Tasks => &icons::TASKS,
            Self::People => &icons::PEOPLE,
            Self::Hex => &icons::MIC,
            Self::Helpers => icons::AGENTS,
            Self::ConnectedApps => icons::CONNECTED_APPS,
            Self::Appearance => icons::APPEARANCE,
            Self::Sync => &icons::DEVICE,
            Self::Privacy => icons::PRIVACY,
            Self::Updates => icons::SETTINGS_UPDATES,
            Self::Diagnostics => icons::DIAGNOSTICS,
        }
    }
}

fn current(section: Section) -> (Page, usize) {
    match section {
        Section::Identity => (Page::General, 0),
        Section::Meetings => (Page::Hex, 3),
        Section::Vocabulary => (Page::Hex, 0),
        Section::AiNotes => (Page::Meetings, 0),
        Section::Features => (Page::Meetings, 1),
        Section::Experimental => (Page::Experimental, 0),
        Section::Tasks => (Page::Tasks, 0),
        Section::MeetingEngine => (Page::Hex, 0),
        Section::PromptLibrary => (Page::Prompts, 0),
        Section::Teams => (Page::People, 0),
        Section::Model => (Page::Hex, 0),
        Section::MeetingModels => (Page::Helpers, 1),
        Section::Connect => (Page::Helpers, 0),
        Section::ConnectedApps => (Page::ConnectedApps, 0),
        Section::HelpersAdvanced => (Page::Diagnostics, 0),
        Section::Privacy => (Page::Privacy, 0),
        Section::Diagnostics => (Page::Diagnostics, 0),
        Section::General => (Page::Appearance, 0),
        Section::Colours => (Page::Appearance, 1),
        Section::TextAndShape => (Page::Appearance, 2),
        Section::Sync => (Page::Sync, 0),
        Section::Updates => (Page::Updates, 0),
        Section::Advanced => (Page::Diagnostics, 0),
        Section::Dictation => (Page::Hex, 1),
        Section::Shortcuts => (Page::Hex, 2),
    }
}

fn active(s: &State) -> (Page, usize) {
    let (page, tab) = current(s.hex.section);
    if page.visible(CHANNEL) && page.shown(s) {
        (page, tab)
    } else {
        (Page::General, 0)
    }
}

pub(in crate::ui) fn section_visible(s: &State, section: Section) -> bool {
    let page = current(section).0;
    page.visible(CHANNEL) && page.shown(s)
}

fn tab_visible(s: &State, page: Page, tab: usize) -> bool {
    (page, tab) != (Page::Meetings, 1) || s.config.features.memory || s.config.features.daily_check
}

pub(crate) fn navigate(s: &mut State, page: Page, tab: usize) {
    if !page.visible(CHANNEL) {
        return;
    }
    s.hex.shell.tab_into_result = false;
    let tab = tab.min(page.tabs().len().saturating_sub(1));
    let tab = if tab_visible(s, page, tab) { tab } else { 0 };
    if page == Page::ConnectedApps && !super::super::isolated() {
        s.connect_agents(false, None);
    }
    let changed = !s.on_hex() || s.hex.section != page.section(tab);
    let timing = if changed {
        crate::ui::Operation::new(crate::ui::TimedAction::Settings)
    } else {
        crate::ui::Operation::default()
    };
    if page == Page::Meetings && tab == 1 && s.hex.shell.kb_base.is_none() {
        load_kb(s);
    }
    if page == Page::Hex && tab == 0 {
        engine::enter(s);
    }
    if page == Page::Appearance && !s.hex.shell.appearance.loaded {
        appearance::load(s);
    }
    if page == Page::Hex && !super::super::isolated() {
        s.hex_check_settings();
    }
    s.hex.shell.navigation_open = false;
    s.hex.shell.linked_from.clear();
    s.hex.shell.restore_scroll = None;
    s.hex.shell.reveal_tab = true;
    s.hex.section = page.section(tab);
    s.hex.select_open = None;
    s.hex.filter = TextEdit::default();
    remember_tab(s, page, tab);
    super::super::scene_scroll(s, "hex-top");
    timing.ready();
}

/// Opens another Settings page from a link, so Back returns to the link where it was.
fn follow_link(tx: &mut Tx, page: Page, tab: usize) {
    follow_link_to(tx, move |s| navigate(s, page, tab));
}

/// [`follow_link`] for a link that `open` takes to one place on the other page.
pub(in crate::ui) fn follow_link_to(tx: &mut Tx, open: impl FnOnce(&mut State) + 'static) {
    tx.read_scroll_offset("hex-scroll", move |s: &mut State, pos, _| {
        let (from, from_tab) = active(s);
        let mut links = std::mem::take(&mut s.hex.shell.linked_from);
        links.push(LinkedFrom {
            page: from,
            tab: from_tab,
            offset: pos.map_or(0.0, |pos| pos.offset[1]),
        });
        open(s);
        s.hex.shell.linked_from = links;
    });
}

/// Settings > People has no tabs. Its key holds the People page's own tab.
fn remember_tab(s: &mut State, page: Page, tab: usize) {
    if page == Page::People {
        return;
    }
    s.hex.shell.last_tabs.insert(page.name().into(), tab);
    if rune::tooling::headless_run().is_none() {
        let mut prefs = UiPrefs::load(&s.store.root);
        prefs.settings_tabs.insert(page.name().into(), tab);
        let _ = prefs.save(&s.store.root);
    }
}

fn back(s: &mut State, tx: &mut Tx) {
    let mut links = std::mem::take(&mut s.hex.shell.linked_from);
    if let Some(from) = links.pop() {
        navigate(s, from.page, from.tab);
        s.hex.shell.linked_from = links;
        s.pending_scroll = None;
        s.hex.shell.restore_scroll = Some((from.offset, 3));
        return;
    }
    let dest = s.hex.shell.back.take();
    s.go_home();
    if let Some(dest) = dest {
        if dest.page != nav::Page::Home {
            s.view = tasks::View::Meetings;
        }
        s.filter = dest.filter;
        s.selected = dest.selected;
        s.live_open = dest.live;
        s.meeting_tab = dest.meeting_tab;
        s.meeting_return = dest.meeting_return;
        match dest.page {
            nav::Page::Tasks => s.view = tasks::View::Tasks,
            nav::Page::Memory if s.config.features.memory => s.memory_open = true,
            nav::Page::Check if s.config.features.daily_check && s.config.features.memory => {
                s.check_open = true;
            }
            nav::Page::Annotations if s.config.features.annotations => s.annotations.open = true,
            nav::Page::People if s.config.features.people => s.view = tasks::View::People,
            _ => {}
        }
        s.switch_question_draft(
            crate::ui::ask_settings::QuestionOwner::Shared,
            s.question_owner(),
        );
        if matches!(
            dest.page,
            nav::Page::Companies
                | nav::Page::TeamDetail
                | nav::Page::Projects
                | nav::Page::ProjectDetail
                | nav::Page::Chats
        ) {
            let company_tab = s.companies.tab;
            s.restore_citation_origin(dest.page);
            if s.companies.selected.is_some() {
                s.companies.tab = company_tab;
            }
        }
        s.refresh_list();
        if let Some((origin, [x, y])) = dest.scroll
            && origin_scroll(s) == Some(origin)
        {
            s.pending_scroll = None;
            tx.scroll_to_instant(origin.0, x, y);
        }
    }
}

pub fn tick(s: &mut State, tx: &mut Tx) -> bool {
    let mut changed = false;
    if let Some((offset, left)) = s.hex.shell.restore_scroll.take() {
        tx.scroll_to_instant("hex-scroll", 0.0, offset);
        s.hex.shell.restore_scroll = left.checked_sub(1).map(|left| (offset, left));
        changed = true;
    }
    if s.on_hex() && std::mem::take(&mut s.hex.shell.reveal_tab) {
        let tab = active(s).1;
        tx.scroll_into_view_in("settings-tabs-scroll", format!("settings-tab-{tab}"));
        changed = true;
    }
    #[cfg(windows)]
    {
        let speech = s.on_hex() && active(s) == (Page::Hex, 0) && !super::super::isolated();
        if speech {
            tx.wake_after(Duration::from_secs(1));
        }
        changed |= host::tick(s, speech);
    }
    if s.on_hex()
        && !super::super::isolated()
        && !s.hex.settings_status_pending
        && (s.hex.status.is_none() || s.hex.connection.expired())
        && s.hex
            .settings_status_at
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(10))
    {
        s.hex_check_settings();
        changed = true;
    }
    if s.on_hex() && s.hex.section == Section::Features && s.hex.shell.kb_base.is_none() {
        load_kb(s);
        changed = true;
    }
    if s.on_hex() && active(s).0 == Page::Appearance && !s.hex.shell.appearance.loaded {
        appearance::load(s);
        changed = true;
    }
    let recording_settings = active(s).0 == Page::Hex;
    if s.on_hex() && recording_settings && !s.hex.shell.recorder_microphones_loaded {
        refresh_recorder_microphones(s);
        changed = true;
    }
    if s.on_hex()
        && recording_settings
        && s.hex.recorder_system_audio
        && !s.hex.shell.recorder_apps_loaded
    {
        refresh_recorder_apps(s);
        changed = true;
    }
    if s.on_hex() {
        let (page, tab) = active(s);
        if s.hex.shell.last_tabs.get(page.name()) != Some(&tab) {
            remember_tab(s, page, tab);
        }
    }
    if s.hex
        .shell
        .highlighted
        .as_ref()
        .is_some_and(|(_, until)| highlight_now(s) >= *until)
    {
        s.hex.shell.highlighted = None;
        changed = true;
    }
    if s.hex
        .shell
        .saved
        .is_some_and(|until| Instant::now() >= until)
    {
        s.hex.shell.saved = None;
        s.ai_notes.notice = None;
        changed = true;
    }
    changed
}
pub(crate) fn highlight_now(s: &State) -> Instant {
    // Headless deadlines follow Rune's virtual clock; live input keeps its wall-clock timing.
    s.hex
        .shell
        .highlight_clock
        .map_or_else(Instant::now, |(start, clock)| {
            start + Duration::from_secs_f64(clock)
        })
}
pub(crate) fn highlight(s: &State, key: &str, p: Palette) -> Color {
    if s.hex
        .shell
        .highlighted
        .as_ref()
        .is_some_and(|(id, until)| id == key && highlight_now(s) < *until)
    {
        p.hit
    } else {
        p.bg.alpha(0.0)
    }
}
/// The name other pages use for [`highlight`].
pub(crate) use highlight as group_highlight;
/// A Settings group: plain rows on the page under one thin line.
pub(crate) fn panel(p: Palette) -> El {
    col()
        .w_full()
        .min_w(Space::X0)
        .py(Space::X4)
        .border_sides([Elevation::RING_SPREAD, 0.0, 0.0, 0.0], p.line)
}

/// Every Settings page uses the one compact row.
pub(super) fn compact_rows(_s: &State) -> bool {
    true
}

pub(crate) fn row_field_kit(k: &Kit, p: Palette) -> Kit {
    let mut kit = k.clone();
    kit.radius.md = 7.0;
    kit.ty.ui_compact = roles::CONTROL.style();
    kit.c.text_base = p.ink;
    kit.c.icon_muted = p.faint;
    kit.glyph.chevron_down = &icons::SELECT_DOWN;
    kit.glyph.chevron_up = &icons::SELECT_UP;
    kit
}

pub(crate) fn short_select_width(s: &State, wide: f32) -> f32 {
    let width = s.app_w.get();
    if width < DRAWER_AT {
        wide.min((width - 240.0).clamp(120.0, 152.0))
    } else {
        wide
    }
}

/// A menu as wide as its chosen value, for settings with short answers.
pub(in crate::ui) fn fit_select(
    s: &State,
    select: Select,
    k: &Kit,
    p: Palette,
    layer: &mut Vec<El>,
) -> El {
    let kit = crate::ui::theme::short_menu_kit(row_field_kit(k, p));
    select
        .appearance(SelectAppearance::Inline)
        .build(&kit, layer)
        .h(Size::CONTROL)
        .px(Space::X10)
        .radius(corner(Radius::ROW))
        .fill(p.chip)
        .max_w(short_select_width(s, 180.0))
}

pub(crate) fn row_control(s: &State, control: El) -> El {
    if s.app_w.get() < DRAWER_AT {
        control.max_w((s.app_w.get() - 64.0).max(0.0))
    } else {
        control
    }
}

pub(crate) fn row_icon(key: &str) -> &'static rune::Icon {
    match key.trim_start_matches("hs-") {
        "relay-preview" => &icons::REFRESH_CW,
        "relay-address" => &icons::NETWORK,
        "relay-last-contact" => &icons::CLOCK,
        key if key.starts_with("relay-paired-device-") => &icons::DEVICE,
        "ask-agent-row" | "ask-meeting-agent-row" => &icons::BOT,
        "ask-model-row" => &icons::CPU,
        "ask-meeting-thinking-row" => &icons::TIMER,
        "ask-chat-thinking-row" => &icons::MESSAGE_SQUARE,
        key if key.starts_with("hex-call-app-") => {
            if key.contains("Teams") {
                &icons::PEOPLE
            } else if key.contains("Meet") {
                &icons::GLOBE
            } else {
                &icons::PHONE_CALL
            }
        }
        "meetings.auto_start" | "offer-calls-row" => &icons::PHONE_CALL,
        "call-end-row" => &icons::CIRCLE_STOP,
        "meetings.record_my_microphone" => &icons::MIC,
        "languages-row" | "meeting-language-mode" | "recorder-allowed-languages-row" => {
            &icons::LANGUAGES
        }
        "vocabulary-row" | "recorder-words-row" => &icons::SPELLING,
        "feature-Memory" => &icons::BRAIN,
        "keep-audio" => &icons::AUDIO_LINES,
        "meetings.retention" => &icons::TRASH,
        "meetings.silence_threshold" => &icons::VOLUME_X,
        "meetings.output_folder" | "sync-folder" => &icons::FOLDER,
        "notes-identity" => &icons::USER,
        "summary-template" => &icons::FILE_TEXT,
        "notes-options" => &icons::SUMMARY,
        "notes-privacy" => &icons::SHIELD_CHECK,
        "dictation.shortcut" => &icons::KEYBOARD,
        "shortcuts.toggle_meeting" => &icons::CIRCLE_STOP,
        "dictation.remove_filler_words" => &icons::ERASER,
        "shortcuts.paste_last" => &icons::CLIPBOARD_PASTE,
        "dictation.max_seconds" => &icons::TIMER,
        "dictation.paste_method" => &icons::CLIPBOARD,
        "dictation.language" => &icons::SPEECH,
        "general.theme" => &icons::PALETTE,
        "general.launch_at_login" => &icons::POWER,
        "general.sound_effects" => &icons::VOLUME_2,
        "labs.meeting_finished_event" => &icons::FLASK,
        "labs.live_captions" => &icons::CAPTIONS,
        "labs.gpu_overlay" => &icons::CPU,
        "cloud.api_key" => &icons::KEY_ROUND,
        "about.build" => &icons::PACKAGE,
        "diagnostics.log_level" => &icons::FILE_CLOCK,
        "network.proxy" => &icons::GLOBE,
        "hex-status" => &icons::AUDIO_WAVEFORM,
        "feature-Daily check" => &icons::CALENDAR_CHECK,
        "feature-Tasks" => &icons::LIST_TODO,
        "feature-Projects" => &icons::FOLDERS,
        "feature-People" => &icons::PEOPLE,
        "feature-Annotations and pictures" => &icons::ANNOTATIONS,
        "feature-Hindi and Telugu engine" => &icons::CPU,
        "feature-Translation" => &icons::LANGUAGES,
        "feature-Other devices" => &icons::RADIO_TOWER,
        "this-pc-name" => &icons::MONITOR,
        "connect-Claude Code" => &icons::CONNECTED,
        "connect-Claude Desktop" => &icons::MONITOR,
        "connect-Codex" => &icons::APP_WINDOW,
        "connect-Cursor" => &icons::MOUSE_POINTER,
        "connect-OpenCode" => &icons::NETWORK,
        "notes-helper-0" => &icons::TERMINAL,
        "notes-helper-1" => &icons::CODE_XML,
        "notes-helper-2" => &icons::SQUARE_TERMINAL,
        key if key.starts_with("sync-device-") => &icons::SMARTPHONE,
        "update-version" => &icons::REFRESH_CW,
        "meetings.providers" | "labs.meetings" | "meetings.enabled" => &icons::PHONE_CALL,
        "meetings.summaries" => &icons::FILE_TEXT,
        "meetings.opencode_model" => &icons::CPU,
        "meetings.show_recording_indicator" | "meetings.recording_indicator_corner" => {
            &icons::MONITOR
        }
        _ => &icons::SLIDERS,
    }
}
pub(crate) fn setting_row(
    s: &State,
    key: &str,
    name: &str,
    help: &str,
    control: El,
    _local: bool,
    p: Palette,
) -> El {
    let copy = cards::settings_copy(name, p)
        .children((!help.is_empty()).then(|| roles::META.wrap(help, p.soft)));
    cards::settings_row(!help.is_empty())
        .key(key)
        .fill(highlight(s, key, p))
        .child(copy)
        .child(row_control(s, control))
}
/// The heading over a Settings group.
pub(crate) fn group_title(title: &str, p: Palette) -> El {
    roles::SMALL.bold().wrap(title, p.soft).ml(Space::X4)
}
pub(crate) fn card(title: &str, body: El, p: Palette) -> El {
    col()
        .w_full()
        .min_w(Space::X0)
        .gap(Space::X6)
        .mt(Space::X16)
        .child(if title.starts_with("Hex") {
            row()
                .ml(Space::X4)
                .items_center()
                .gap(Space::X6)
                .child(icons::draw(&icons::HEX_MARK, 14.0, p.soft))
                .child(roles::SMALL.bold().wrap(title, p.soft))
        } else {
            group_title(title, p)
        })
        .child(panel(p).child(body.w_full()))
}
fn advanced(s: &State, body: El, p: Palette) -> El {
    let page = active(s).0.name();
    let open = s.hex.shell.advanced.contains(page) || s.hex.section == Section::Advanced;
    let mut out = col().w_full().mt(18.0).child(
        crate::ui::cards::fold_control("Advanced", "settings-advanced", open, p).on_press(
            move |s: &mut State| {
                if !s.hex.shell.advanced.remove(page) {
                    s.hex.shell.advanced.insert(page);
                }
                if s.hex.section == Section::Advanced {
                    s.hex.section = Section::Updates;
                }
            },
        ),
    );
    if open {
        out = out.child(body);
    }
    out
}

#[derive(Clone)]
struct Destination {
    key: String,
    name: String,
    words: String,
    page: Page,
    tab: usize,
    advanced: bool,
    /// The card on the page, when names repeat between cards.
    group: Option<&'static str>,
}
fn entry(
    key: &str,
    name: &str,
    words: &str,
    page: Page,
    tab: usize,
    advanced: bool,
) -> Destination {
    Destination {
        key: key.into(),
        name: name.into(),
        words: words.into(),
        page,
        tab,
        advanced,
        group: None,
    }
}
/// Hex's own setting for signing in to a network proxy with the Windows account.
const PROXY_SIGN_IN: &str = "labs.windows_proxy_sign_in";
/// True when the installed Hex offers [`PROXY_SIGN_IN`]; otherwise nothing is shown for it.
fn offers_proxy_sign_in(st: &Setting) -> bool {
    st.key == PROXY_SIGN_IN && st.kind == "bool" && st.available != Some(false)
}
fn location(st: &Setting) -> (Page, usize, bool) {
    let key = st.key.as_str();
    match key {
        "meetings.audio_retention"
        | "labs.expire_meeting_audio"
        | "meetings.retention"
        | "meetings.output_folder" => (Page::Privacy, 0, false),
        "meetings.silence_threshold" | "labs.meeting_finished_event" => (Page::Hex, 3, true),
        "meetings.record_my_microphone" => (Page::Hex, 1, false),
        "meetings.providers" | "meetings.auto_start" => (Page::Hex, 2, false),
        "labs.live_captions"
        | "labs.meetings"
        | "meetings.enabled"
        | "meetings.show_recording_indicator"
        | "meetings.recording_indicator_corner" => (Page::Hex, 3, false),
        "meetings.summaries" | "meetings.opencode_model" => (Page::Meetings, 0, false),
        "about.build" | "diagnostics.log_level" | "labs.gpu_overlay" => {
            (Page::Diagnostics, 0, false)
        }
        "cloud.api_key" | "network.proxy" => (Page::Hex, 0, true),
        PROXY_SIGN_IN => (Page::Hex, 0, false),
        "sound_effects" | "sound_effect_volume" | "sound_theme" | "ui_language" => {
            (Page::Appearance, 0, false)
        }
        "history_retention"
        | "screenshots.folder"
        | "capture.folder"
        | "capture.media_days"
        | "capture.bundle_days" => (Page::Privacy, 0, false),
        "transcription.model" | "transcription.language" | "vocabulary_boost" => {
            (Page::Hex, 0, false)
        }
        _ if st.key.contains("hotkey") || st.key.contains("shortcut") => (Page::Hex, 0, false),
        _ if !st.key.contains('.') => (Page::Hex, 0, true),
        _ => match place(st) {
            Place::In(Section::Meetings) => (Page::Hex, 3, false),
            Place::In(Section::General) => (Page::Appearance, 0, false),
            Place::In(Section::Dictation) => (
                Page::Hex,
                0,
                matches!(key, "dictation.max_seconds" | "dictation.paste_method"),
            ),
            Place::In(Section::Shortcuts) => (Page::Hex, 0, false),
            _ => (Page::Diagnostics, 0, false),
        },
    }
}
pub(super) fn setting_name(st: &Setting) -> String {
    match st.key.as_str() {
        "labs.meetings" | "meetings.enabled" => "Enable meeting recording".into(),
        "meetings.providers" => "Call apps".into(),
        "meetings.summaries" => "Hex summaries".into(),
        "meetings.opencode_model" => "OpenCode summary model".into(),
        "meetings.show_recording_indicator" => "Show recording indicator".into(),
        "meetings.recording_indicator_corner" => "Indicator position".into(),
        "dictation.max_seconds" => "Maximum dictation length (seconds)".into(),
        "labs.gpu_overlay" => "GPU recording overlay".into(),
        "cloud.api_key" => "Cloud credential".into(),
        "about.build" => "Hex build".into(),
        "network.proxy" => "Download proxy".into(),
        PROXY_SIGN_IN => "Sign in to the proxy with your Windows account".into(),
        "diagnostics.log_level" => "Log level".into(),
        "labs.meeting_finished_event" => "Recording-finished notification".into(),
        "meetings.auto_start" => "Start when a call starts".into(),
        "meetings.record_my_microphone" => "Record my microphone".into(),
        "shortcuts.toggle_meeting" => "Start or stop a meeting".into(),
        "shortcuts.paste_last" => "Paste last shortcut".into(),
        "dictation.shortcut" => "Dictate".into(),
        "dictation.language" => "Dictation language".into(),
        "general.launch_at_login" => "Open Hex when you sign in to Windows".into(),
        _ => human(st, place(st)),
    }
}
pub(super) fn setting_help(st: &Setting) -> String {
    match st.key.as_str() {
        "meetings.auto_start" => "Hex starts recording when a supported call starts.".into(),
        "cloud.api_key" => {
            "Optional Hex cloud credential. This value cannot be edited here.".into()
        }
        "meetings.summaries" => {
            "Separate from Sidenote summaries. Turning this on may create a second summary.".into()
        }
        "meetings.opencode_model" => "Used when Hex writes a summary with OpenCode.".into(),
        "meetings.providers" => "Choose what Hex does when a call starts in each app.".into(),
        "labs.gpu_overlay" => "Experimental GPU rendering for the recording overlay.".into(),
        PROXY_SIGN_IN => "For Hex's own downloads. Sidenote's model downloads don't use it.".into(),
        "labs.meetings" | "meetings.enabled" => "Hex records calls for Sidenote.".into(),
        _ if st.about.contains(&st.key)
            || st.about.contains('{')
            || st.about.to_ascii_lowercase().contains("json")
            || st
                .about
                .split_whitespace()
                .any(|word| word.contains('_') || word.trim_end_matches('.').contains('.')) =>
        {
            "Managed by Hex. Changes also apply in Hex.".into()
        }
        _ => one_line(&st.about),
    }
}
fn app_index() -> Vec<Destination> {
    vec![
        entry(
            "sidenote-theme-mode",
            "Sidenote theme mode",
            "appearance light dark match windows system color",
            Page::Appearance,
            0,
            false,
        ),
        entry(
            import::KEY,
            "Import meetings",
            "granola csv export hex folder",
            Page::General,
            0,
            false,
        ),
        entry(
            "labs-stop-forgotten",
            "Stop forgotten recordings",
            "Labs forgotten idle auto stop minutes",
            Page::Diagnostics,
            0,
            false,
        ),
        entry(
            "labs-measure-files",
            "Measure recording files (diagnostics)",
            "Labs probe WAV growing files",
            Page::Diagnostics,
            0,
            false,
        ),
        entry(
            "labs-process-windows",
            "Process meetings in 5-minute windows (test)",
            "Labs evidence audio windows timing backlog",
            Page::Diagnostics,
            0,
            false,
        ),
        entry(
            "notes-identity",
            "Your name",
            "identity profile",
            Page::General,
            0,
            false,
        ),
        entry(
            "notes-options",
            "Write a meeting summary when a meeting ends",
            "AI notes Notes automatic summary",
            Page::Meetings,
            0,
            false,
        ),
        entry(
            "summary-template",
            "Summary template",
            "AI notes Notes instructions prompt",
            Page::Meetings,
            0,
            false,
        ),
        entry(
            "notes-scripts-card",
            "Summaries from your own script",
            "AI notes scripts engine",
            Page::Meetings,
            0,
            true,
        ),
        entry(
            "knowledge-base",
            "Knowledge base",
            "daily check repository revision source folders company roster",
            Page::Meetings,
            1,
            false,
        ),
        entry(
            "feature-Daily check",
            "Daily check",
            "tasks",
            Page::Meetings,
            1,
            false,
        ),
        entry(
            "engine-notes-writer",
            "Notes writer",
            "meeting engine notes summary agent helper writer",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "engine-model-en",
            "English model",
            "meeting engine transcription speech model english",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "engine-model-hi",
            "Hindi model",
            "meeting engine transcription speech model hindi",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "engine-model-te",
            "Telugu model",
            "meeting engine transcription speech model telugu",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "engine-worker-threads",
            "Parallel transcription jobs",
            "meeting engine transcription worker threads parallel",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "engine-transcription-deadline",
            "Time limit for a full transcript",
            "meeting engine transcription deadline timeout seconds",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "engine-request-deadline",
            "Time limit for one transcription request",
            "meeting engine transcription request deadline timeout seconds",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "engine-translation-model",
            "Translation model",
            "meeting engine translate english model",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "engine-title-model",
            "Title model",
            "meeting engine meeting title model",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "engine-tasks-model",
            "Task model",
            "meeting engine tasks follow-ups model",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "engine-comparison-model",
            "Comparison model",
            "meeting engine compare outside notes model",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "engine-prompt-notes",
            "Notes prompt",
            "meeting engine prompt instructions notes summary reset default",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "engine-prompt-translation",
            "Translation prompt",
            "meeting engine prompt instructions translation reset default",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "engine-step-tasks",
            "Tasks step",
            "meeting engine optional step tasks follow-ups on off",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "engine-step-title",
            "Meeting title step",
            "meeting engine optional step title on off",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "engine-step-comparison",
            "Comparison step",
            "meeting engine optional step compare outside notes on off",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "engine-import",
            "Import from scripts",
            "meeting engine import migrate script settings",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "feature-Tasks",
            "Tasks",
            "features Turn Tasks and task tools on or off.",
            Page::General,
            0,
            false,
        ),
        entry(
            "feature-People",
            "People",
            "features experimental Turn People and meeting history on or off.",
            Page::General,
            0,
            false,
        ),
        entry(
            "feature-Projects",
            "Projects",
            "features experimental Turn Projects and project tools on or off.",
            Page::General,
            0,
            false,
        ),
        entry(
            "feature-Memory",
            "Memory",
            "features experimental Turn Memory, memory tools, and Daily check on or off.",
            Page::General,
            0,
            false,
        ),
        entry(
            "work-tasks-layout",
            "Tasks open as",
            "tasks list board layout view",
            Page::Tasks,
            0,
            false,
        ),
        entry(
            "work-tasks-grouping",
            "Group tasks by",
            "group by status owner due project meeting team",
            Page::Tasks,
            0,
            false,
        ),
        entry(
            "work-tasks-who",
            "Show",
            "mine everyone unassigned filter",
            Page::Tasks,
            0,
            false,
        ),
        entry(
            "agent-instructions",
            "Meeting summary instructions",
            "AI notes Notes prompt library instructions tasks",
            Page::Prompts,
            0,
            false,
        ),
        entry(
            "people-team-domains",
            "Our team domains",
            "People team domains email internal",
            Page::People,
            0,
            false,
        ),
        entry(
            "people-ask-unsure",
            "Ask me when unsure",
            "People unsure confirm guest personal email",
            Page::People,
            0,
            false,
        ),
        entry(
            "people-waiting",
            "Waiting for you",
            "People confirm review waiting",
            Page::People,
            0,
            false,
        ),
        entry(
            "settings-teams",
            "Teams",
            "Teams people members aliases",
            Page::People,
            0,
            false,
        ),
        entry(
            "people-roster",
            "Our team",
            "People person roster names",
            Page::People,
            0,
            false,
        ),
        entry(
            "people-roster",
            "External",
            "People external company",
            Page::People,
            1,
            false,
        ),
        entry(
            "people-import",
            "How people are added",
            "People import contacts",
            Page::People,
            0,
            false,
        ),
        entry(
            "hex-vocabulary",
            "Names and terms",
            "Vocabulary spelling",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "spoken-languages",
            "Languages you speak",
            "languages meeting languages",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "ai-notes-settings",
            "Models and agents",
            "Claude Codex OpenCode AI helpers meeting summary thinking effort",
            Page::Helpers,
            0,
            false,
        ),
        entry(
            "ask-agent-row",
            "Ask agent",
            "Claude Code Codex OpenCode models and agents",
            Page::Helpers,
            0,
            false,
        ),
        entry(
            "ask-model-row",
            "Ask model",
            "models and agents model",
            Page::Helpers,
            0,
            false,
        ),
        entry(
            "ask-meeting-agent-row",
            "Agent during meetings",
            "Codex Claude OpenCode live recording model low medium",
            Page::Helpers,
            0,
            false,
        ),
        entry(
            "ask-meeting-thinking-row",
            "Thinking during meetings",
            "effort low medium high recording",
            Page::Helpers,
            0,
            false,
        ),
        entry(
            "ask-chat-thinking-row",
            "Thinking in chats",
            "effort low medium high",
            Page::Helpers,
            0,
            false,
        ),
        entry(
            "annotation-agent-row",
            "Annotation agent",
            "Annotation notes Claude Code Codex",
            Page::Helpers,
            0,
            false,
        ),
        entry(
            "annotation-model-row",
            "Annotation model",
            "Annotation notes model",
            Page::Helpers,
            0,
            false,
        ),
        entry(
            "mcp-connect",
            "Connected apps",
            "MCP connect Claude Codex Cursor OpenCode Desktop",
            Page::ConnectedApps,
            0,
            false,
        ),
        entry(
            "speech-models",
            "Speech model",
            "Model languages download",
            Page::Helpers,
            1,
            false,
        ),
        entry(
            "notes-model-0",
            "Summary model",
            "Meeting summary model",
            Page::Helpers,
            0,
            false,
        ),
        entry(
            "notes-privacy",
            "What is sent",
            "privacy transcript audio requests",
            Page::Privacy,
            0,
            false,
        ),
        entry(
            registry::SOURCE_KEY,
            "Update source",
            "update folder diagnostics",
            Page::Diagnostics,
            0,
            false,
        ),
        entry(
            "response-times",
            "Response times",
            "latency timing performance",
            Page::Diagnostics,
            0,
            false,
        ),
        entry(
            "helper-advanced",
            "Agent diagnostics",
            "helper helpers meeting summary model sample sign in safety rules",
            Page::Diagnostics,
            0,
            false,
        ),
        entry(
            "meeting-language-mode",
            "Language handling",
            "routing pipeline",
            Page::Helpers,
            1,
            true,
        ),
        entry(
            "speech-model-anuvani-lid-int8",
            "Anuvani language identification",
            "language identification detection",
            Page::Helpers,
            1,
            true,
        ),
        entry(
            "recorder-microphone-row",
            "Microphone",
            "microphone input recording audio built-in",
            Page::Hex,
            1,
            false,
        ),
        entry(
            "recorder-system-audio-row",
            "Record system audio",
            "system audio output other side call recording built-in",
            Page::Hex,
            1,
            false,
        ),
        entry(
            "recorder-no-speech-row",
            "Discard recordings with no speech",
            "no speech empty silent recording discard delete built-in",
            Page::Hex,
            3,
            false,
        ),
        entry(
            "offer-calls-row",
            "Offer to record calls",
            "call detection ask teams zoom meet microphone background record",
            Page::Hex,
            3,
            false,
        ),
        entry(
            "call-end-row",
            "Ask to stop when the call ends",
            "call ended over stop question recording",
            Page::Hex,
            3,
            false,
        ),
        entry(
            "meeting-icon-capture-row",
            PILL_IN_CAPTURES,
            "hide screen captures recording meeting icon",
            Page::Hex,
            3,
            false,
        ),
        entry(
            "label-speakers-row",
            LABEL_SPEAKERS,
            "speaker voices who said names voice model download remove meeting recording",
            Page::Hex,
            3,
            false,
        ),
        entry(
            "live-transcript-agents-row",
            LIVE_TRANSCRIPT,
            "live reading agent AI share MCP model provider meeting recording",
            Page::Hex,
            3,
            false,
        ),
        entry(
            "recorder-allowed-languages",
            recorder_words::ALLOWED_LANGUAGES_TITLE,
            "allowed languages automatic detection built-in recorder only my languages",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "recorder-words",
            recorder_words::WORDS_TITLE,
            "words to recognise vocabulary spelling built-in recorder sidenote list",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "recorder-gguf-row",
            "Speech model",
            "speech model parakeet gguf download recording built-in",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "recorder-native-note",
            "Built-in recorder readiness",
            "ready missing worker speech model recording built-in",
            Page::Hex,
            0,
            false,
        ),
        entry(
            "feature-Other devices",
            "Other devices",
            "sync",
            Page::Sync,
            0,
            false,
        ),
        entry(
            "sync-folder",
            "Sync folder",
            "data directory",
            Page::Sync,
            0,
            true,
        ),
        entry(
            registry::APPLICATION_KEY,
            "Check for updates",
            "version what changed",
            Page::Updates,
            0,
            false,
        ),
    ]
}
/// The rows on Colours and Text and shape, from the lists that draw them.
fn appearance_rows() -> impl Iterator<Item = Destination> {
    let row = |key: &str, name: &str, words: &str, tab: usize| {
        let words = format!("{} {words}", Page::Appearance.tabs()[tab]);
        entry(key, name, &words, Page::Appearance, tab, false)
    };
    let colours = crate::ui::theme::ColourToken::ALL
        .into_iter()
        .map(move |token| {
            let key = colours::row_key(token);
            let group = token.group().title();
            Destination {
                group: Some(group),
                ..row(&key, token.label(), group, 1)
            }
        });
    let look = look_shape::ROWS
        .into_iter()
        .map(move |(key, name, hint)| row(key, name, hint.unwrap_or_default(), 2));
    colours.chain(look)
}
fn searchable_hex_key(st: &Setting) -> bool {
    let (page, tab, _) = location(st);
    page != Page::Hex || tab > 0 || offers_proxy_sign_in(st)
}
/// Whether this app can tell that a call is on.
const LOOKS_FOR_CALLS: bool = cfg!(any(windows, test));
/// Whether this app has the floating pill.
const SHOWS_PILL: bool = cfg!(any(windows, test));

fn index(s: &State) -> Vec<Destination> {
    index_for_channel(s, CHANNEL)
}

fn index_for_channel(s: &State, channel: Channel) -> Vec<Destination> {
    let mut entries = app_index();
    entries.extend(
        AppFeature::EXPERIMENTAL
            .into_iter()
            .filter(|feat| !is_general_feature(*feat))
            .map(|feat| {
                entry(
                    &format!("feature-{}", feat.name()),
                    feat.name(),
                    feat.description(),
                    Page::Experimental,
                    0,
                    false,
                )
            }),
    );
    entries.push(entry(
        "relay-preview",
        "Relay sync (preview)",
        "Labs experimental tasks",
        Page::Sync,
        0,
        true,
    ));
    if s.hex.shell.relay.enabled {
        entries.push(entry(
            "relay-address",
            "Relay address",
            "sync endpoint server",
            Page::Sync,
            0,
            true,
        ));
    }
    entries.retain(|dest| {
        let required = match dest.key.as_str() {
            "annotation-agent-row" | "annotation-model-row" => Some(AppFeature::Annotations),
            "engine-model-hi"
            | "engine-model-te"
            | "spoken-languages"
            | "meeting-language-mode"
            | "speech-model-anuvani-lid-int8"
            | "labs-process-windows" => Some(AppFeature::IndicEngine),
            "engine-translation-model" | "engine-prompt-translation" => {
                Some(AppFeature::Translation)
            }
            _ => None,
        };
        let available = match dest.key.as_str() {
            "offer-calls-row" => LOOKS_FOR_CALLS,
            "call-end-row" => LOOKS_FOR_CALLS && s.config.offer_to_record_calls,
            "meeting-icon-capture-row" => SHOWS_PILL,
            _ => true,
        };
        available
            && (dest.page != Page::People || s.config.features.people)
            && tab_visible(s, dest.page, dest.tab)
            && required.is_none_or(|feature| s.config.features.enabled(feature))
            && (dest.key != "speech-model-anuvani-lid-int8"
                || s.models.has_local_files("anuvani-lid-int8"))
            && (dest.key != "notes-scripts-card"
                || s.ai_notes
                    .settings
                    .as_ref()
                    .is_some_and(|settings| settings.script.is_some()))
    });
    entries.extend(
        s.hex
            .settings
            .iter()
            .filter(|st| !readable::windows_only_hidden(st) && searchable_hex_key(st))
            .map(|st| {
                let (page, tab, advanced) = location(st);
                let key = if matches!(
                    st.key.as_str(),
                    "meetings.audio_retention" | "labs.expire_meeting_audio"
                ) {
                    "keep-audio".into()
                } else {
                    format!("hs-{}", st.key)
                };
                entry(
                    &key,
                    &if key == "keep-audio" {
                        "Keep audio".into()
                    } else {
                        setting_name(st)
                    },
                    &format!("{} {}", st.key, st.about),
                    page,
                    tab,
                    advanced,
                )
            }),
    );
    entries.extend(appearance_rows());
    let mut seen = HashSet::new();
    entries.retain(|dest| {
        dest.page.visible(channel)
            && dest.page.shown(s)
            && seen.insert((dest.key.clone(), dest.page.name(), dest.tab))
    });
    for alias in legacy_aliases() {
        if let Some(dest) = entries.iter_mut().find(|d| d.key == alias.target) {
            dest.words.push(' ');
            dest.words.push_str(&alias.words);
        }
    }
    entries.sort_by_key(|dest| Page::ALL.iter().position(|page| *page == dest.page));
    entries
}
struct LegacyAlias {
    target: String,
    words: String,
}
fn legacy_aliases() -> &'static [LegacyAlias] {
    static ALIASES: std::sync::LazyLock<Vec<LegacyAlias>> = std::sync::LazyLock::new(|| {
        let rows: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tools/ui-fixtures/settings-search-map.json"
        ))
        .expect("Settings search map");
        rows.as_array()
            .expect("Settings search rows")
            .iter()
            .map(|row| LegacyAlias {
                target: row["target"].as_str().expect("Settings target").into(),
                words: row["search_aliases"]
                    .as_array()
                    .expect("Settings aliases")
                    .iter()
                    .filter_map(|v| v.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            })
            .collect()
    });
    &ALIASES
}
fn matches(item: &Destination, query: &str) -> bool {
    let text = format!("{} {} {}", item.name, item.words, item.page.name());
    registry::matches_text(&text, query)
}
fn results(s: &State) -> Vec<Destination> {
    let words = s.hex.filter.text.to_lowercase();
    index(s)
        .into_iter()
        .filter(|item| matches(item, &words))
        .collect()
}
fn jump(s: &mut State, dest: Destination) {
    if matches!(
        dest.key.as_str(),
        "people-roster" | "settings-teams" | "people-import"
    ) {
        s.open_people_tab(dest.tab);
        if dest.key == "settings-teams" {
            let team = s.tasks.teams.teams.first().cloned();
            super::super::teams::open(s, team);
            if let Some(editor) = &mut s.people.team_editor {
                editor.advanced = true;
            }
        }
        s.hex.shell.highlighted =
            Some((dest.key.clone(), highlight_now(s) + Duration::from_secs(2)));
        super::super::scene_scroll(s, &dest.key);
        return;
    }
    navigate(s, dest.page, dest.tab);
    if dest.advanced {
        s.hex.shell.advanced.insert(dest.page.name());
    }
    if matches!(
        dest.key.as_str(),
        "hs-meetings.summaries" | "hs-meetings.opencode_model"
    ) {
        s.hex.open_groups.insert("hex-summaries");
    }
    if matches!(dest.key.as_str(), "ai-notes-settings" | "notes-model-0") {
        s.ai_notes.model_open = true;
    }
    if dest.key == "settings-teams" {
        let team = s.tasks.teams.teams.first().cloned();
        super::super::teams::open(s, team);
        if let Some(editor) = &mut s.people.team_editor {
            editor.advanced = true;
        }
    }
    if (dest.page, dest.tab) == (Page::Appearance, 1) {
        colours::close_picker(s);
    }
    if engine::advanced_target(&dest.key) {
        s.hex.shell.engine.unused_open = true;
    }
    if dest.key == "spoken-languages" {
        s.hex.open_groups.insert("languages");
    }
    if dest.key == "knowledge-base" {
        s.hex.shell.kb_open = true;
    }
    if dest.key == "hex-vocabulary" {
        s.hex.open_groups.insert("vocabulary-edit");
    }
    s.hex.shell.highlighted = Some((dest.key.clone(), highlight_now(s) + Duration::from_secs(2)));
    super::super::scene_scroll(s, &dest.key);
}

fn open_search_result(s: &mut State, tx: &mut Tx, dest: Destination) {
    jump(s, dest);
    s.hex.shell.tab_into_result = true;
    tx.blur();
}

pub fn sidebar(s: &State, k: &Kit, p: Palette) -> El {
    if !nav_docked(s) {
        return col().key("settings-sidebar").w(0.0).h_full();
    }
    settings_list(s, k, p, nav::open_width(s), true).h_full()
}

fn drawer_open(s: &State) -> bool {
    s.app_w.get() < DRAWER_AT && (s.hex.shell.navigation_open || s.hex.filter.focused)
}

/// The settings list sits beside the page and carries the sidebar toggle in its own top row.
pub fn nav_docked(s: &State) -> bool {
    s.app_w.get() >= DRAWER_AT && !s.hex.shell.nav_hidden
}

pub fn nav_open(s: &State) -> bool {
    nav_docked(s) || drawer_open(s)
}

/// Ctrl+\ and the top-left toggle: fold the list, or open and close the narrow drawer.
pub fn toggle_nav(s: &mut State) {
    if s.app_w.get() >= DRAWER_AT {
        s.hex.shell.nav_hidden = !s.hex.shell.nav_hidden;
        if rune::tooling::headless_run().is_none() {
            let _ = UiPrefs::save_settings_nav_hidden(&s.store.root, s.hex.shell.nav_hidden);
        }
    } else if drawer_open(s) {
        close_drawer(s);
    } else {
        s.hex.shell.navigation_open = true;
    }
}

fn close_drawer(s: &mut State) {
    s.hex.shell.navigation_open = false;
    s.hex.filter.focused = false;
}

fn list_row(glyph: &'static rune::Icon, name: &str, active: bool, p: Palette) -> El {
    let ink = if active { p.ink } else { p.soft };
    let state = if active {
        NavItemState::Selected
    } else {
        NavItemState::Rest
    };
    nav_item(
        name,
        Some(icons::draw(glyph, ICON_SLOT, ink).a11y_hidden()),
        None,
        state,
        true,
        p,
    )
    .help(name)
    .focus_fill(p.chip)
    .focus_ring(1.0, 0.0, p.line)
}

fn settings_back(p: Palette) -> El {
    list_row(&icons::CHEVRON_LEFT, "Back", false, p)
        .label("Back (Esc)")
        .on_press(back)
}

fn settings_list(s: &State, k: &Kit, p: Palette, width: f32, docked: bool) -> El {
    let mut list = col()
        .w_full()
        .gap(ROW_GAP)
        .px(8.0)
        .pt(12.0)
        .pb(8.0)
        .child(settings_back(p).key("settings-back"))
        .child(
            TextInput::new(&s.hex.filter)
                .leading_icon(&icons::SEARCH)
                .leading_icon_size(icons::ROW)
                .trailing(
                    roles::META
                        .line("/", p.faint)
                        .px(6.0)
                        .radius(crate::ui::kit::tokens::corner(5.0))
                        .border(1.0, p.line),
                )
                .placeholder("Search settings")
                .label("Search settings")
                .height(30.0)
                .plain()
                .on_line_edit(|s: &mut State| &mut s.hex.filter)
                .on_submit(|s: &mut State, tx: &mut Tx| {
                    if let Some(dest) = results(s).into_iter().next() {
                        open_search_result(s, tx, dest);
                    }
                })
                .build(k)
                .key("hex-filter")
                .w_full()
                .radius(crate::ui::kit::tokens::corner(8.0))
                .fill(p.chip)
                .outline(if s.hex.filter.focused { 1.0 } else { 0.0 }, -1.0, p.faint)
                .mt(4.0)
                .mb(8.0),
        );
    if !s.hex.filter.text.trim().is_empty() {
        let matches = results(s);
        if matches.is_empty() {
            list = list.child(roles::SMALL.wrap(
                format!(
                    "No setting matches \"{}\". Try a shorter word.",
                    s.hex.filter.text
                ),
                p.soft,
            ));
        }
        for dest in matches {
            let path = path(&dest);
            list = list.child(
                pressable(
                    col()
                        .w_full()
                        .gap(4.0)
                        .padding(8.0)
                        .child(roles::NAME.wrap(&dest.name, p.ink))
                        .child(roles::META.wrap(path, p.soft)),
                )
                .key(format!("find-setting-{}", dest.key))
                .radius(crate::ui::kit::tokens::corner(6.0))
                .hover(p.chip)
                .focus_ring(1.0, 0.0, p.line)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    open_search_result(s, tx, dest.clone());
                }),
            );
        }
    } else {
        let (active, _) = active(s);
        let mut previous_group: Option<&'static str> = None;
        for page in Page::ALL
            .into_iter()
            .filter(|page| page.visible(CHANNEL) && page.shown(s))
        {
            let group = page.group();
            if previous_group != Some(group) {
                let slug = group.to_ascii_lowercase().replace(' ', "-");
                let heading = roles::Role {
                    lh: 20.0,
                    ..roles::SMALL
                };
                list = list.child(
                    row()
                        .h(heading.lh)
                        .px(ROW_PAD)
                        .items_center()
                        .mt(12.0)
                        .mb(2.0)
                        .child(heading.line(group, p.soft))
                        .key(format!("settings-heading-{slug}")),
                );
                previous_group = Some(group);
            }
            let button = list_row(page.icon(), page.name(), active == page, p)
                .key(format!("settings-page-{}", page.name()))
                .label(page.name())
                .help(page.name())
                .on_press(move |s: &mut State| {
                    let tab = if page == Page::Helpers {
                        0
                    } else {
                        s.hex.shell.last_tabs.get(page.name()).copied().unwrap_or(0)
                    };
                    navigate(s, page, tab);
                });
            list = list.child(button);
        }
    }
    col()
        .key("settings-sidebar")
        .w(width)
        .min_h(0.0)
        .fill(p.side)
        .child(nav::workspace_row(p, docked))
        .child(scroll(list, "settings-list-scroll"))
}
fn path(dest: &Destination) -> String {
    let tab = dest.page.tabs().get(dest.tab).copied();
    [Some(dest.page.name()), tab, dest.group]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" / ")
}
/// The page's tabs in one track. It scrolls sideways when large text makes it wider than the page.
fn tab_bar(s: &State, p: Palette, page: Page, selected: usize) -> El {
    let variant = SegmentedVariant::Regular;
    let narrow = s.app_w.get() < DRAWER_AT;
    let tabs = page
        .tabs()
        .iter()
        .enumerate()
        .filter(|(tab, _)| tab_visible(s, page, *tab) || *tab == selected)
        .map(|(tab, name)| {
            let selected = tab == selected;
            let item = segment(
                "settings-tabs",
                segment_label(*name, selected, variant, p),
                None,
                selected,
                variant,
                p,
            )
            .key(format!("settings-tab-{tab}"))
            .role("tab")
            .label(*name)
            .focus_selected(selected)
            .focus_ring(2.0, 1.0, p.accent)
            .hover(p.button_hover)
            .press_on_return()
            .on_press(move |s: &mut State| navigate(s, page, tab));
            if narrow { item.px(Space::X6) } else { item }
        });
    let track = segmented_track(tabs, variant, p)
        .key("settings-tabs")
        .role("tablist")
        .label(format!("{} sections", page.name()))
        .self_start();
    col()
        .key("settings-tabs-scroll")
        .w_full()
        .min_w(Space::X0)
        .mt(Space::X16)
        .scroll_x()
        .child(track)
}
fn has_hex_rows(s: &State, page: Page, tab: usize, folded: bool) -> bool {
    s.hex.settings.iter().any(|st| {
        !readable::windows_only_hidden(st)
            && location(st) == (page, tab, folded)
            && !matches!(
                st.key.as_str(),
                "meetings.summaries" | "meetings.opencode_model" | "meetings.providers"
            )
    })
}
fn hex_rows(
    s: &State,
    k: &Kit,
    p: Palette,
    layer: &mut Vec<El>,
    page: Page,
    tab: usize,
    folded: bool,
) -> El {
    let mut items: Vec<_> = s
        .hex
        .settings
        .iter()
        .filter(|st| !readable::windows_only_hidden(st) && location(st) == (page, tab, folded))
        .filter(|st| {
            !matches!(
                st.key.as_str(),
                "meetings.summaries" | "meetings.opencode_model" | "meetings.providers"
            )
        })
        .collect();
    items.sort_by_key(|st| match st.key.as_str() {
        "meetings.enabled" | "labs.meetings" => 0,
        "meetings.auto_start" => 1,
        "meetings.record_my_microphone" => 2,
        "meetings.show_recording_indicator" => 3,
        "meetings.recording_indicator_corner" => 4,
        "labs.live_captions" => 5,
        _ => 6,
    });
    let has_row = items.iter().any(|st| {
        matches!(
            st.key.as_str(),
            "meetings.audio_retention" | "labs.expire_meeting_audio"
        )
    });
    let mut body = col().w_full();
    if has_row {
        body = body.child(
            keep_audio_row(s, k, p, layer)
                .key("keep-audio")
                .fill(highlight(s, "keep-audio", p)),
        );
    }
    for st in items {
        if matches!(
            st.key.as_str(),
            "meetings.audio_retention" | "labs.expire_meeting_audio"
        ) {
            continue;
        }
        body = body.child(super::setting_row(s, k, st, place(st), p, layer));
    }
    body
}
const GENERAL_FEATURES: [AppFeature; 4] = [
    AppFeature::Tasks,
    AppFeature::People,
    AppFeature::Projects,
    AppFeature::Memory,
];

fn is_general_feature(feat: AppFeature) -> bool {
    GENERAL_FEATURES.contains(&feat)
}

fn feature_description(feat: AppFeature) -> &'static str {
    match feat {
        AppFeature::Tasks => "Turn Tasks and task tools on or off.",
        AppFeature::People => "Experimental. Turn People and meeting history on or off.",
        AppFeature::Projects => "Experimental. Turn Projects and project tools on or off.",
        AppFeature::Memory => "Experimental. Turn Memory, memory tools, and Daily check on or off.",
        _ => feat.description(),
    }
}

fn daily_check_needs_memory(s: &State, k: &Kit, p: Palette) -> El {
    let switch = Switch::new(s.config.features.daily_check)
        .label("Daily check")
        .hide_label()
        .on_toggle(move |s: &mut State| s.toggle_feature(AppFeature::DailyCheck))
        .build(k);
    let notice = row()
        .key("daily-check-memory-notice")
        .w_full()
        .min_w(Space::X0)
        .flex_wrap()
        .items_center()
        .gap(Space::X6)
        .child(roles::META.wrap("Daily check needs Memory.", p.soft))
        .child(
            crate::ui::widgets::link("Memory setting", p)
                .key("daily-check-memory-link")
                .label("Memory setting")
                .shrink()
                .min_h(Space::X32)
                .px(Space::X0)
                .py(Space::X7)
                .focus_ring(Space::X2, Space::X2, p.accent)
                .on_press(|s: &mut State, tx: &mut Tx| {
                    if let Some(dest) = index(s).into_iter().find(|d| d.key == "feature-Memory") {
                        follow_link_to(tx, move |s| jump(s, dest));
                    }
                }),
        );
    let copy = cards::settings_copy("Daily check", p)
        .child(roles::META.wrap(
            "Sidenote checks your meeting knowledge for gaps and conflicts each day.",
            p.soft,
        ))
        .child(notice);
    cards::settings_row(true)
        .key("feature-Daily check")
        .fill(highlight(s, "feature-Daily check", p))
        .child(copy)
        .child(row_control(s, switch))
}

fn feature(s: &State, k: &Kit, feature: AppFeature, name: &str, help: &str, p: Palette) -> El {
    if feature == AppFeature::Translation
        && s.config
            .engine_settings
            .stages
            .translation_enabled_at_ms
            .is_none()
    {
        return setting_row(
            s,
            "feature-Translation",
            name,
            "Requires a qualified translation provider.",
            roles::META.line("Unavailable", p.soft),
            true,
            p,
        );
    }
    setting_row(
        s,
        &format!("feature-{}", feature.name()),
        name,
        help,
        Switch::new(s.config.features.enabled(feature))
            .label(name)
            .hide_label()
            .on_toggle(move |s: &mut State| s.toggle_feature(feature))
            .build(k),
        !matches!(feature, AppFeature::OtherDevices),
        p,
    )
}
fn recorder_saved(s: &mut State) {
    s.feature_error = None;
    s.hex.shell.saved = Some(Instant::now() + Duration::from_secs(2));
}

fn recorder_save_failed(s: &mut State) {
    s.feature_error = Some("Could not save recorder settings. Try again.".into());
}

fn set_recorder_microphone(s: &mut State, microphone: Option<String>) {
    match UiPrefs::save_recorder_microphone(&s.store.root, microphone.clone()) {
        Ok(()) => {
            s.hex.recorder_microphone = microphone;
            recorder_saved(s);
        }
        Err(_) => recorder_save_failed(s),
    }
}

fn set_recorder_system_audio(s: &mut State, system_audio: bool) {
    match UiPrefs::save_recorder_system_audio(&s.store.root, system_audio) {
        Ok(()) => {
            s.hex.recorder_system_audio = system_audio;
            recorder_saved(s);
        }
        Err(_) => recorder_save_failed(s),
    }
}

fn set_recorder_discard_no_speech(s: &mut State, discard: bool) {
    match UiPrefs::save_recorder_discard_no_speech(&s.store.root, discard) {
        Ok(()) => {
            s.hex.recorder_discard_no_speech = discard;
            recorder_saved(s);
        }
        Err(_) => recorder_save_failed(s),
    }
}

fn set_recorder_system_source(
    s: &mut State,
    system_source: sidenote_recorder::capture::audio_source::SourceChoice,
) {
    match UiPrefs::save_recorder_system_source(&s.store.root, system_source.clone()) {
        Ok(()) => {
            s.hex.recorder_system_source = system_source;
            recorder_saved(s);
        }
        Err(_) => recorder_save_failed(s),
    }
}

/// Lists playing applications off the UI thread. The answer arrives as
/// `Msg::RecordingApps`; a failed spawn is treated as an empty loaded list so
/// the settings page does not ask every frame.
pub(super) fn refresh_recorder_apps(s: &mut State) {
    if s.hex.shell.recorder_apps_loading {
        return;
    }
    s.hex.shell.recorder_apps_loading =
        s.hex_spawn(move |_| Msg::RecordingApps(sidenote::recorder::playing_audio_apps()));
    if !s.hex.shell.recorder_apps_loading {
        s.hex.shell.recorder_apps = Vec::new();
        s.hex.shell.recorder_apps_loaded = true;
    }
}

/// Lists microphones once, off the UI thread, when the Recording tab is
/// shown. The answer arrives as `Msg::RecordingMicrophones`.
pub(super) fn refresh_recorder_microphones(s: &mut State) {
    s.hex.shell.recorder_microphones_loaded = true;
    s.hex_spawn(|_| Msg::RecordingMicrophones(sidenote::recorder::microphone_devices()));
}

/// Shows the listed microphones. A failed listing says nothing about the
/// saved one, so it is kept.
pub(super) fn show_recorder_microphones(s: &mut State, devices: Option<Vec<(String, String)>>) {
    if let Some(devices) = devices {
        s.hex.shell.recorder_microphones = devices;
        clear_saved_microphone_if_absent(s);
    }
}

/// Clears the saved microphone when its endpoint id is absent from the
/// loaded device list, so a stale id never silently selects nothing.
fn clear_saved_microphone_if_absent(s: &mut State) {
    let absent = s.hex.recorder_microphone.as_ref().is_some_and(|saved| {
        !s.hex
            .shell
            .recorder_microphones
            .iter()
            .any(|(device, _)| device == saved)
    });
    if absent {
        set_recorder_microphone(s, None);
    }
}

const ALL_SYSTEM_AUDIO: &str = "All system audio";

/// The system-source row's help. Windows leaves out a tree while another app
/// inside it plays (with a 200 ms check gap), and Linux falls back to matching
/// by name when neither a Flatpak id nor an executable path can be read.
const SYSTEM_SOURCE_HELP: &str = if cfg!(windows) {
    "Capture all system audio, or one application playing now. While another app it started plays, the chosen app is left out; sounds under 200 ms from that other app may still be recorded."
} else {
    "Capture all system audio, or one application playing now. If an app's path cannot be read, another program with the same name may be recorded too."
};

/// Select labels for `devices`, keyed by endpoint id: duplicate names are
/// disambiguated with their id so picking a label always picks one device.
fn microphone_options(devices: &[(String, String)]) -> Vec<String> {
    let mut options = vec!["System default".to_owned()];
    for (id, name) in devices {
        let duplicated = devices.iter().filter(|(_, other)| other == name).count() > 1;
        options.push(if duplicated {
            format!("{name} ({id})")
        } else {
            name.clone()
        });
    }
    options
}

/// The endpoint id a chosen microphone label names, by exact label match
/// against the id-keyed options rather than a first name match.
fn microphone_id_for_label(devices: &[(String, String)], label: &str) -> Option<String> {
    if label == "System default" {
        return None;
    }
    let options = microphone_options(devices);
    let index = options.iter().position(|option| option == label)?;
    devices.get(index.checked_sub(1)?).map(|(id, _)| id.clone())
}

/// The microphone label for a saved endpoint id, or the system default.
fn microphone_current_label<'a>(
    devices: &'a [(String, String)],
    saved: Option<&str>,
    options: &'a [String],
) -> &'a str {
    let index = saved
        .and_then(|id| devices.iter().position(|(device, _)| device == id))
        .map(|position| position + 1);
    index
        .and_then(|index| options.get(index))
        .map_or("System default", String::as_str)
}

/// An app's label in the system-source select. Its id is added unless the
/// name alone can only mean this app.
fn app_label(
    apps: &[sidenote_recorder::capture::audio_source::SourceEntry],
    app: &sidenote_recorder::capture::audio_source::SourceEntry,
) -> String {
    let duplicated = apps.iter().filter(|other| other.name == app.name).count() > 1;
    if duplicated || app.name == ALL_SYSTEM_AUDIO || app.name.ends_with(')') {
        format!("{} ({})", app.name, app.id)
    } else {
        app.name.clone()
    }
}

/// System-source select labels: all audio, then playing apps, with a saved
/// app kept visible and marked when it is not playing now.
fn system_source_options(
    apps: &[sidenote_recorder::capture::audio_source::SourceEntry],
    saved: &sidenote_recorder::capture::audio_source::SourceChoice,
) -> Vec<String> {
    use sidenote_recorder::capture::audio_source::SourceChoice;
    let mut options = vec![ALL_SYSTEM_AUDIO.to_owned()];
    options.extend(apps.iter().map(|app| app_label(apps, app)));
    if let SourceChoice::App { id, name } = saved
        && !apps.iter().any(|app| app.id == *id)
    {
        options.push(format!("{name} (not playing now)"));
    }
    options
}

/// The choice a system-source label names. Labels are matched exactly after
/// duplicate-name disambiguation, as the microphone row does.
fn system_source_for_label(
    apps: &[sidenote_recorder::capture::audio_source::SourceEntry],
    saved: &sidenote_recorder::capture::audio_source::SourceChoice,
    label: &str,
) -> sidenote_recorder::capture::audio_source::SourceChoice {
    use sidenote_recorder::capture::audio_source::SourceChoice;
    if label == ALL_SYSTEM_AUDIO {
        return SourceChoice::All;
    }
    for app in apps {
        if app_label(apps, app) == label {
            return SourceChoice::App {
                id: app.id.clone(),
                name: app.name.clone(),
            };
        }
    }
    if let SourceChoice::App { id, name } = saved
        && label == format!("{name} (not playing now)")
    {
        return SourceChoice::App {
            id: id.clone(),
            name: name.clone(),
        };
    }
    saved.clone()
}

/// The label the saved system-source choice currently selects.
fn system_source_current_label(
    apps: &[sidenote_recorder::capture::audio_source::SourceEntry],
    saved: &sidenote_recorder::capture::audio_source::SourceChoice,
) -> String {
    use sidenote_recorder::capture::audio_source::SourceChoice;
    match saved {
        SourceChoice::All => ALL_SYSTEM_AUDIO.to_owned(),
        SourceChoice::App { id, name } => apps
            .iter()
            .find(|app| app.id == *id)
            .map(|app| app_label(apps, app))
            .unwrap_or_else(|| format!("{name} (not playing now)")),
    }
}

fn recording_microphone(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let devices = &s.hex.shell.recorder_microphones;
    let microphone_help = if devices.is_empty() {
        "No microphone list is available here. The built-in recorder uses the system default."
    } else {
        "Used by the built-in recorder."
    };
    let microphone = if devices.is_empty() {
        roles::CONTROL.line("System default", p.soft)
    } else {
        let options = microphone_options(devices);
        let current =
            microphone_current_label(devices, s.hex.recorder_microphone.as_deref(), &options);
        fit_select(
            s,
            Select::new("recorder-microphone-select", &options)
                .label("Microphone")
                .current(Some(current))
                .open(s.hex.select_open.as_deref() == Some("recorder-microphone-select"))
                .on_toggle(|s: &mut State| {
                    s.hex.select_open = if s.hex.select_open.is_some() {
                        None
                    } else {
                        Some("recorder-microphone-select".into())
                    };
                })
                .on_close(|s: &mut State| s.hex.select_open = None)
                .on_choose(|s: &mut State, value: &str, _: &mut Tx| {
                    let microphone =
                        microphone_id_for_label(&s.hex.shell.recorder_microphones, value);
                    set_recorder_microphone(s, microphone);
                    s.hex.select_open = None;
                }),
            k,
            p,
            layer,
        )
    };
    let apps = &s.hex.shell.recorder_apps;
    let source_options = system_source_options(apps, &s.hex.recorder_system_source);
    let source_current = system_source_current_label(apps, &s.hex.recorder_system_source);
    let system_source_select = fit_select(
        s,
        Select::new("recorder-system-source-select", &source_options)
            .label("System audio source")
            .current(Some(source_current.as_str()))
            .open(s.hex.select_open.as_deref() == Some("recorder-system-source-select"))
            .on_toggle(|s: &mut State| {
                s.hex.select_open = if s.hex.select_open.is_some() {
                    None
                } else {
                    refresh_recorder_apps(s);
                    Some("recorder-system-source-select".into())
                };
            })
            .on_close(|s: &mut State| s.hex.select_open = None)
            .on_choose(|s: &mut State, value: &str, _: &mut Tx| {
                let choice = system_source_for_label(
                    &s.hex.shell.recorder_apps,
                    &s.hex.recorder_system_source,
                    value,
                );
                set_recorder_system_source(s, choice);
                s.hex.select_open = None;
            }),
        k,
        p,
        layer,
    );
    let system_audio = s.hex.recorder_system_audio;
    col()
        .w_full()
        .child(setting_row(
            s,
            "recorder-microphone-row",
            "Microphone",
            microphone_help,
            microphone,
            false,
            p,
        ))
        .child(setting_row(
            s,
            "recorder-system-audio-row",
            "Record system audio",
            "Also capture the other side of the call from the system output.",
            Switch::new(system_audio)
                .label("Record system audio")
                .hide_label()
                .on_toggle(move |s: &mut State| set_recorder_system_audio(s, !system_audio))
                .build(k)
                .key("recorder-system-audio-toggle"),
            true,
            p,
        ))
        .children(system_audio.then(|| {
            setting_row(
                s,
                "recorder-system-source-row",
                "System audio source",
                SYSTEM_SOURCE_HELP,
                system_source_select,
                true,
                p,
            )
        }))
}

fn recording_no_speech(s: &State, k: &Kit, p: Palette) -> El {
    let discard = s.hex.recorder_discard_no_speech;
    setting_row(
        s,
        "recorder-no-speech-row",
        "Discard recordings with no speech",
        "Move a recording to Deleted notes when you stop it and nobody spoke.",
        Switch::new(discard)
            .label("Discard recordings with no speech")
            .hide_label()
            .on_toggle(move |s: &mut State| set_recorder_discard_no_speech(s, !discard))
            .build(k)
            .key("recorder-no-speech-toggle"),
        true,
        p,
    )
}

const LIVE_TRANSCRIPT: &str = "Live transcript for agents";

/// The one switch that lets agents on this PC read a meeting while it is recorded.
fn recording_live_transcript(s: &State, k: &Kit, p: Palette) -> El {
    let on = s.config.live_transcript_for_agents;
    setting_row(
        s,
        "live-transcript-agents-row",
        LIVE_TRANSCRIPT,
        "When this is on, any agent on this PC can read any meeting while it's recording. What it reads goes to that agent's model provider.",
        Switch::new(on)
            .label(LIVE_TRANSCRIPT)
            .hide_label()
            .on_toggle(move |s: &mut State| {
                save_recorder_config(s, |config| config.live_transcript_for_agents = !on);
            })
            .build(k)
            .key("live-transcript-agents-toggle"),
        true,
        p,
    )
}

const LABEL_SPEAKERS: &str = "Tell speakers apart";

/// Numbering the other voices after a recording, and the model it needs. Turning it on never
/// downloads anything.
fn recording_label_speakers(s: &State, k: &Kit, p: Palette) -> El {
    let on = s.config.label_speakers;
    let switch = setting_row(
        s,
        "label-speakers-row",
        LABEL_SPEAKERS,
        "After a recording ends, Sidenote separates the other voices and calls them Speaker 1, Speaker 2 and so on. This happens on this PC. It doesn\u{2019}t save or send a voiceprint of anyone.",
        Switch::new(on)
            .label(LABEL_SPEAKERS)
            .hide_label()
            .on_toggle(move |s: &mut State| {
                save_recorder_config(s, |config| config.label_speakers = !on);
            })
            .build(k)
            .key("label-speakers-toggle"),
        true,
        p,
    );
    col()
        .w_full()
        .child(switch)
        .children(super::super::models::voice_model_row(s, p))
}

const PILL_IN_CAPTURES: &str = "Show the floating pill in screenshots and recordings";

fn recording_pill_captures(s: &State, k: &Kit, p: Palette) -> El {
    let visible = s.config.meeting_icon_in_captures;
    setting_row(
        s,
        "meeting-icon-capture-row",
        PILL_IN_CAPTURES,
        "Turn this off to keep the pill out of screen captures.",
        Switch::new(visible)
            .label(PILL_IN_CAPTURES)
            .hide_label()
            .on_toggle(move |s: &mut State| {
                save_recorder_config(s, |config| config.meeting_icon_in_captures = !visible);
            })
            .build(k)
            .key("meeting-icon-capture-toggle"),
        true,
        p,
    )
}

/// The two questions about calls. Only the Windows app can look for calls.
fn recording_calls(s: &State, k: &Kit, p: Palette) -> Option<El> {
    if !LOOKS_FOR_CALLS {
        return None;
    }
    let offer = s.config.offer_to_record_calls;
    let ask = s.config.ask_to_stop_when_call_ends;
    let offers = setting_row(
        s,
        "offer-calls-row",
        "Offer to record calls",
        "While Sidenote is open, it checks in the background whether a call app or browser is using the microphone, and asks if you want to record. Nothing records until you press Record.",
        Switch::new(offer)
            .label("Offer to record calls")
            .hide_label()
            .on_toggle(move |s: &mut State| {
                save_recorder_config(s, |config| config.offer_to_record_calls = !offer);
            })
            .build(k)
            .key("offer-calls-toggle"),
        true,
        p,
    );
    let ends = offer.then(|| {
        setting_row(
            s,
            "call-end-row",
            "Ask to stop when the call ends",
            "For recordings you started from an offer. If you don't answer, the recording goes on.",
            Switch::new(ask)
                .label("Ask to stop when the call ends")
                .hide_label()
                .on_toggle(move |s: &mut State| {
                    save_recorder_config(s, |config| config.ask_to_stop_when_call_ends = !ask);
                })
                .build(k)
                .key("call-end-toggle"),
            true,
            p,
        )
    });
    Some(col().w_full().child(offers).children(ends))
}

fn recording_engine_status(s: &State, p: Palette) -> El {
    let note = match sidenote::recorder::native_availability() {
        sidenote_recorder::Availability::Ready => "Built-in recorder is ready.".to_owned(),
        sidenote_recorder::Availability::Unavailable(message)
        | sidenote_recorder::Availability::NeedsSetup(message) => message,
    };
    col()
        .w_full()
        .child(
            roles::SMALL
                .wrap(note, p.soft)
                .px(Space::X16)
                .py(Space::X14)
                .key("recorder-native-note"),
        )
        .child(recorder_gguf_download(s, p))
}

/// The built-in recorder's speech-model download: the pinned Parakeet GGUF (Hex's catalog pin, ported in `sidenote-recorder`), installed through the same verified store as the meeting models. Hidden once Sidenote's own store holds any GGUF speech model; a model available only in Hex's folder is shown ready and shared read-only instead, and a lone `.part` file still offers Resume.
fn recorder_gguf_download(s: &State, p: Palette) -> El {
    let id = sidenote::recorder::NATIVE_GGUF_MODEL_ID;
    if s.models.any_gguf_installed_own() {
        return rune::el();
    }
    if s.models.gguf_shared_from_hex() {
        return setting_row(
            s,
            "recorder-gguf-row",
            "Speech model",
            "Uses a verified GGUF speech model already on this PC in Hex's models folder. Nothing is copied or changed there; download Sidenote's own copy only if Hex is removed.",
            roles::CONTROL.line("Ready (shared from Hex)", p.ok),
            true,
            p,
        );
    }
    let bytes = sidenote::core::model_catalog::model(id).map_or(0, |model| model.bytes());
    let partial = s.models.has_partial(id);
    setting_row(
        s,
        "recorder-gguf-row",
        "Speech model",
        &format!(
            "Parakeet v2 GGUF ({:.0} MB) for the built-in recorder. Downloads once, checksum-verified; no Hex needed.{}",
            bytes as f64 / 1_000_000.0,
            if partial {
                " A partial download is saved on this PC and will resume."
            } else {
                ""
            }
        ),
        crate::ui::widgets::action(
            if partial {
                "Resume speech model download"
            } else {
                "Download speech model"
            },
            p,
        )
        .key("recorder-gguf-download")
        .label("Download speech model for the built-in recorder")
        .on_press(move |s: &mut State| s.model_download(id, false)),
        true,
        p,
    )
}

fn hex_meetings_exist_in(meetings: &std::path::Path) -> bool {
    std::fs::read_dir(meetings).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_dir())
                && entry.path().join("manifest.json").is_file()
        })
    })
}

fn hex_import_card(p: Palette) -> Option<El> {
    let models = sidenote::recorder::hex_gguf_models();
    let meetings = hex_meetings_exist_in(&sidenote::core::meetings_dir());
    if models.is_empty() && !meetings {
        return None;
    }
    let mut body = col().w_full().px(Space::X16).py(Space::X14).gap(Space::X8);
    if !models.is_empty() {
        body = body.child(roles::SMALL.wrap("Hex speech models found", p.soft));
        for (id, _) in models {
            let name = sidenote::core::model_catalog::model(id).map_or(id, |model| model.name);
            body = body.child(
                row()
                    .key(format!("from-hex-model-{id}"))
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(roles::CONTROL.wrap(name, p.ink).grow(1.0).min_w(0.0))
                    .child(roles::META.line("Used read-only", p.soft)),
            );
        }
        body = body.child(roles::SMALL.wrap(
            "Sidenote reads these files in place and does not change Hex's copies.",
            p.soft,
        ));
    }
    if meetings {
        body = body.child(
            roles::SMALL
                .wrap("Hex meetings on this PC appear in Sidenote.", p.soft)
                .key("from-hex-meetings"),
        );
    }
    Some(card("From Hex", body, p).key("from-hex-card"))
}

fn save_labs(s: &mut State, edit: impl FnOnce(&mut sidenote::core::meeting_watch::Labs)) {
    if !save_config(s, |config| edit(&mut config.labs)) {
        s.feature_error = Some("Could not save Labs settings. Try again.".into());
    }
}
fn save_recorder_config(s: &mut State, edit: impl FnOnce(&mut sidenote::core::Config)) {
    if !save_config(s, edit) {
        recorder_save_failed(s);
    }
}
fn save_config(s: &mut State, edit: impl FnOnce(&mut sidenote::core::Config)) -> bool {
    let result = sidenote::core::Config::load_in(&s.store.root).and_then(|mut config| {
        edit(&mut config);
        config.save(&s.store.root)?;
        Ok(config)
    });
    let Ok(config) = result else {
        return false;
    };
    s.config = config;
    recorder_saved(s);
    true
}
fn labs(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let minutes = s.config.labs.silence_minutes.minutes();
    let options = [10, 20, 30, 60].map(|n| format!("{n} minutes"));
    let current = format!("{minutes} minutes");
    let duration = fit_select(
        s,
        Select::new("labs-silence-minutes", &options)
            .label("Stop after no speech for")
            .current(Some(current.as_str()))
            .open(s.hex.select_open.as_deref() == Some("labs-silence-minutes"))
            .on_toggle(|s: &mut State| {
                s.hex.select_open = if s.hex.select_open.is_some() {
                    None
                } else {
                    Some("labs-silence-minutes".into())
                };
            })
            .on_close(|s: &mut State| s.hex.select_open = None)
            .on_choose(|s: &mut State, value: &str, _: &mut Tx| {
                use sidenote::core::meeting_watch::SilenceMinutes;
                let minutes = match value {
                    "10 minutes" => SilenceMinutes::Ten,
                    "30 minutes" => SilenceMinutes::Thirty,
                    "60 minutes" => SilenceMinutes::Sixty,
                    _ => SilenceMinutes::Twenty,
                };
                save_labs(s, |labs| labs.silence_minutes = minutes);
                s.hex.select_open = None;
            }),
        k,
        p,
        layer,
    );
    card("Labs", col().w_full()
        .children(s.config.features.indic_engine.then(|| setting_row(s, "labs-language-detection", "Language detection (experimental)",
            "Enable the standalone prepared-audio language stage. Writes advisory guesses only; transcription stays unchanged. Confidence thresholds are uncalibrated.",
            Switch::new(s.config.labs.language_detection)
                .label("Language detection (experimental)").hide_label()
                .on_toggle(|s: &mut State| save_labs(s, |labs| labs.language_detection = !labs.language_detection)).build(k).key("labs-language-detection-toggle"), true, p)))
        .child(setting_row(s, "labs-stop-forgotten", "Stop forgotten recordings",
            &format!("If a recording hears no speech for {minutes} minutes, Sidenote stops it so it doesn't run for hours."),
            Switch::new(s.config.labs.stop_forgotten_recordings)
                .label("Stop forgotten recordings").hide_label()
                .on_toggle(|s: &mut State| save_labs(s, |labs| labs.stop_forgotten_recordings = !labs.stop_forgotten_recordings)).build(k).key("labs-stop-forgotten-toggle"), true, p))
        .child(setting_row(s, "labs-silence-duration", "Stop after no speech for", "Choose 10, 20, 30 or 60 minutes.", duration, false, p))
        .child(setting_row(s, "labs-measure-files", "Measure recording files (diagnostics)",
            "Save file sizes, WAV header details and transcript line counts during recordings. No audio or text is saved.",
            Switch::new(s.config.labs.measure_recording_files)
                .label("Measure recording files (diagnostics)").hide_label()
                .on_toggle(|s: &mut State| save_labs(s, |labs| labs.measure_recording_files = !labs.measure_recording_files)).build(k).key("labs-measure-files-toggle"), true, p))
        .children(s.config.features.indic_engine.then(|| setting_row(s, "labs-process-windows", "Process meetings in 5-minute windows (test)",
            "Test calls only. Runs Telugu and Hindi models while recording and saves audio windows, results and timings in Sidenote. May slow live transcription. Your meeting notes stay as they are.",
            Switch::new(s.config.labs.process_meeting_windows)
                .label("Process meetings in 5-minute windows (test)").hide_label()
                .on_toggle(|s: &mut State| save_labs(s, |labs| labs.process_meeting_windows = !labs.process_meeting_windows)).build(k).key("labs-process-windows-toggle"), true, p))), p)
}
fn save_device_name(s: &mut State) {
    s.hex.shell.device_name_error = None;
    if s.relay_ui.pairing_busy() {
        s.hex.shell.device_name_error =
            Some("Finish or cancel pairing before renaming this device.".into());
        return;
    }
    let Some(name) = sidenote::core::DeviceSettings::valid_name(&s.hex.shell.device_name.text)
    else {
        s.hex.shell.device_name_error =
            Some("Use 1 to 80 characters, with no control characters.".into());
        return;
    };
    match sidenote::core::relay_preview::pairing::rename_device(&s.store.root, &name) {
        Ok(()) => {
            s.hex.shell.device_name = TextEdit::new(&name);
            s.relay_refresh();
            s.request_refresh();
            let tail = if s.hex.shell.relay.enabled {
                " Paired devices show it after their next sync."
            } else {
                ""
            };
            s.toast = Some((format!("Name saved.{tail}"), Instant::now()));
        }
        Err(_) => {
            s.hex.shell.device_name_error = Some("Could not save the name. Try again.".into())
        }
    }
}
/// The date is when the newest of the device's meetings was recorded, not when it arrived.
fn folder_device_line(count: usize, latest: Option<chrono::DateTime<chrono::Local>>) -> String {
    let latest = latest
        .map(|t| format!(" Latest meeting recorded {}.", t.format("%-d %b %Y")))
        .unwrap_or_default();
    format!("{count} meetings received.{latest}")
}
fn devices(s: &State, k: &Kit, p: Palette) -> El {
    let help = if s.relay_ui.pairing_busy() {
        "Finish or cancel pairing first."
    } else {
        "Other devices show this name. Press Enter to save."
    };
    let mut out = col().w_full().child(setting_row(
        s,
        "this-pc-name",
        "This device's name",
        help,
        TextInput::new(&s.hex.shell.device_name)
            .height(30.0)
            .label("This device's name")
            .on_line_edit(|s: &mut State| &mut s.hex.shell.device_name)
            .on_submit(|s: &mut State, _| save_device_name(s))
            .build(&row_field_kit(k, p))
            .key("device-name-input")
            .w(220.0),
        false,
        p,
    ));
    if let Some(error) = &s.hex.shell.device_name_error {
        out = out.child(
            roles::SMALL
                .wrap(error, p.warn)
                .padding(14.0)
                .role("alert")
                .key("device-name-error"),
        );
    }
    let mut peers = BTreeMap::<&str, (usize, Option<chrono::DateTime<chrono::Local>>)>::new();
    for meeting in &s.meetings {
        if let Some(device) = meeting.device.as_deref() {
            let entry = peers.entry(device).or_default();
            entry.0 += 1;
            entry.1 = entry.1.max(meeting.started);
        }
    }
    for (device, (count, last)) in peers {
        out = out.child(setting_row(
            s,
            &format!("sync-device-{device}"),
            device,
            &folder_device_line(count, last),
            roles::CONTROL.line("Received", p.soft),
            false,
            p,
        ));
    }
    out.child(
        roles::SMALL
            .wrap(
                "Folder sync lists the meetings each device recorded. It does not show whether a device is online.",
                p.soft,
            )
            .padding(14.0)
            .key("sync-devices-no-online"),
    )
}
fn relay_labs(s: &State, k: &Kit, p: Palette) -> El {
    setting_row(
        s,
        "relay-preview",
        "Relay sync (preview)",
        "Tasks, teams, People labels, projects, Memory and your name use the relay. A backup stays on this PC.\nA lost or stolen device can't be removed in this preview. If that happens, turn off relay sync on all devices.",
        Switch::new(s.hex.shell.relay.enabled)
            .label("Relay sync (preview)")
            .hide_label()
            .on_toggle(|s: &mut State| {
                let mut settings = s.hex.shell.relay.clone();
                settings.enabled = !settings.enabled;
                if !settings.enabled {
                    s.relay_cancel();
                }
                match settings.save(&s.store.root) {
                    Ok(()) => {
                        s.hex.shell.relay =
                            sidenote::core::relay_preview::Settings::load(&s.store.root)
                                .unwrap_or(settings);
                        s.relay_refresh();
                        s.request_refresh();
                        s.hex.shell.relay_error = None;
                        s.toast = Some((
                            "Relay preview changed. Your folder data is kept.".into(),
                            Instant::now(),
                        ));
                    }
                    Err(error) => {
                        s.hex.shell.relay_error = Some(
                            sidenote::core::validation_message(&error)
                                .unwrap_or("Could not save relay preview settings.")
                                .into(),
                        );
                    }
                }
            })
            .build(k)
            .key("relay-preview-toggle"),
        true,
        p,
    )
}
fn relay_address(s: &State, k: &Kit, p: Palette) -> El {
    if !s.hex.shell.relay.enabled {
        return col();
    }
    let mut out = col().w_full().child(setting_row(
        s,
        "relay-address",
        "Relay address",
        "Your relay's address, like wss://relay.example.com. Press Enter to save.",
        TextInput::new(&s.hex.shell.relay_address)
            .height(30.0)
            .label("Relay address")
            .placeholder("wss://relay.example.com")
            .on_edit(|s: &mut State| &mut s.hex.shell.relay_address)
            .on_submit(|s: &mut State, _| {
                let mut settings = s.hex.shell.relay.clone();
                settings.address = s.hex.shell.relay_address.text.trim().into();
                match settings.save(&s.store.root) {
                    Ok(()) => {
                        s.relay_cancel();
                        s.relay_refresh();
                        let connected = sidenote::core::relay_preview::get(&s.store.root)
                            .and_then(|preview| preview.map(|p| p.online(true)).unwrap_or(Ok(())));
                        s.hex.shell.relay_error = connected.err().map(|_| {
                            "Address saved. Restart Sidenote if sync does not reconnect.".into()
                        });
                    }
                    Err(_) => {
                        s.hex.shell.relay_error =
                            Some("Use a WSS origin on port 443 or ws://127.0.0.1:port.".into())
                    }
                }
            })
            .build(&row_field_kit(k, p))
            .key("relay-address-input")
            .w(300.0),
        false,
        p,
    ));
    let operational = &s.relay_ui.operational;
    let contact = operational
        .last_contact
        .as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%-d %b %Y, %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "Not yet contacted".into());
    out = out.child(setting_row(
        s,
        "relay-last-contact",
        "Last relay check",
        "Last time this PC checked that the relay answered. It says nothing about other devices.",
        roles::SMALL.wrap(contact, p.soft),
        false,
        p,
    ));
    if !operational.message.is_empty() {
        out = out.child(
            roles::SMALL
                .wrap(
                    &operational.message,
                    if operational.read_only {
                        p.warn
                    } else {
                        p.soft
                    },
                )
                .padding(14.0)
                .key("relay-contact-status")
                .role("status"),
        );
    }
    if operational.read_only {
        out = out.child(
            roles::SMALL
                .wrap(
                    "Relay changes are read-only. Folder sync keeps working.",
                    p.soft,
                )
                .padding(14.0)
                .key("relay-read-only-note"),
        );
    }
    out
}
fn vocabulary(s: &State, k: &Kit, p: Palette) -> El {
    let mut out = col()
        .key("hex-vocabulary")
        .w_full()
        .fill(highlight(s, "hex-vocabulary", p))
        .child(setting_row(
            s,
            "vocabulary-row",
            "Names and terms",
            "Hex and Sidenote spell these right in transcripts and summaries.",
            crate::ui::widgets::action("Edit terms", p)
                .px(10.0)
                .radius(crate::ui::kit::tokens::corner(7.0))
                .key("vocabulary-edit")
                .on_press(|s: &mut State| {
                    if !s.hex.open_groups.remove("vocabulary-edit") {
                        s.hex.open_groups.insert("vocabulary-edit");
                    }
                }),
            true,
            p,
        ));
    if s.hex.open_groups.contains("vocabulary-edit") {
        out = out.child(vocabulary_section(s, k, p).padding(14.0));
    }
    out
}
fn sync_page(s: &State, k: &Kit, p: Palette) -> El {
    let devices = col().w_full().child(card(
        "Devices",
        devices(s, k, p).child(feature(
            s,
            k,
            AppFeature::OtherDevices,
            "Other devices",
            &match s.nav.peers {
                0 => "Show meetings recorded on your other devices.".into(),
                1 => "1 meeting from another device.".into(),
                n => format!("{n} meetings from other devices."),
            },
            p,
        )),
        p,
    ));
    if s.hex.shell.relay.enabled {
        col()
            .w_full()
            .child(card("Labs", relay_labs(s, k, p), p).key("relay-labs-card"))
            .child(super::super::relay::section(s, k, p))
            .child(devices)
    } else {
        col()
            .w_full()
            .child(devices)
            .child(super::super::relay::peers_card(s, p))
            .child(card("Labs", relay_labs(s, k, p), p).key("relay-labs-card"))
    }
}
fn hex_fold(title: &str, key: &str, open: bool, p: Palette) -> El {
    crate::ui::cards::fold_control(title, key, open, p).child(icons::draw(
        &icons::HEX_MARK,
        14.0,
        p.soft,
    ))
}
fn hex_summaries(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let settings: Vec<_> = s
        .hex
        .settings
        .iter()
        .filter(|st| {
            matches!(
                st.key.as_str(),
                "meetings.summaries" | "meetings.opencode_model"
            )
        })
        .collect();
    if settings.is_empty() {
        return rune::el();
    }
    let open = s.hex.open_groups.contains("hex-summaries");
    let mut out = col().w_full().mt(18.0).child(
        hex_fold("Hex · Summaries", "hex-summaries", open, p).on_press(|s: &mut State| {
            if !s.hex.open_groups.remove("hex-summaries") {
                s.hex.open_groups.insert("hex-summaries");
            }
        }),
    );
    if open {
        let mut rows = col().w_full();
        for st in settings.into_iter() {
            rows = rows.child(super::setting_row(s, k, st, place(st), p, layer));
        }
        out = out.child(card("Hex · Separate summary engine", rows, p));
    }
    out
}
fn load_kb(s: &mut State) {
    let config = s.config.clone();
    let kb = &config.knowledge_base;
    s.hex.shell.kb_fields = [
        TextEdit::new(&kb.repo_path),
        TextEdit::new(&kb.revision),
        TextEdit::new(kb.source_roots.join("\n")),
        TextEdit::new(&kb.company_name),
        TextEdit::new(&kb.people_roster_source),
    ];
    s.hex.shell.kb_base = Some(config);
}
fn edited_kb(s: &State) -> sidenote::core::config::KnowledgeBase {
    kb_edits(
        &s.hex
            .shell
            .kb_base
            .as_ref()
            .unwrap_or(&s.config)
            .knowledge_base,
        &s.hex.shell.kb_fields,
    )
}
fn kb_edits(
    base: &sidenote::core::config::KnowledgeBase,
    fields: &[TextEdit; 5],
) -> sidenote::core::config::KnowledgeBase {
    let mut kb = base.clone();
    if fields[0].text != base.repo_path {
        kb.repo_path = fields[0].text.clone();
    }
    if fields[1].text != base.revision {
        kb.revision = fields[1].text.clone();
    }
    if fields[2].text != base.source_roots.join("\n") {
        kb.source_roots = fields[2]
            .text
            .split('\n')
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
    }
    if fields[3].text != base.company_name {
        kb.company_name = fields[3].text.clone();
    }
    if fields[4].text != base.people_roster_source {
        kb.people_roster_source = fields[4].text.clone();
    }
    kb
}
fn save_kb(s: &mut State) {
    let kb = edited_kb(s);
    if !kb.is_empty()
        && let Err(reason) = kb.validate()
    {
        s.hex.shell.kb_error = Some(reason.into());
        return;
    }
    let mut config = s.hex.shell.kb_base.as_ref().unwrap_or(&s.config).clone();
    config.knowledge_base = kb;
    match config.save(&s.store.root) {
        Ok(()) => {
            s.config = config;
            load_kb(s);
            s.people.affiliations.notice = None;
            s.request_refresh();
            s.hex.shell.kb_error = None;
            s.hex.shell.saved = Some(Instant::now() + Duration::from_secs(2));
        }
        Err(error) => {
            s.hex.shell.kb_error = Some(kb_save_error(&error));
            if let Ok(fresh) = sidenote::core::Config::load_in(&s.store.root) {
                rebase_kb(s, fresh);
            }
        }
    }
}
/// After a failed save, refresh the card from disk: fields the user changed keep
/// their draft text, untouched fields take the current value on disk.
fn rebase_kb(s: &mut State, fresh: sidenote::core::Config) {
    let was = &s
        .hex
        .shell
        .kb_base
        .as_ref()
        .unwrap_or(&s.config)
        .knowledge_base;
    let now = &fresh.knowledge_base;
    let pairs = [
        (was.repo_path.clone(), now.repo_path.clone()),
        (was.revision.clone(), now.revision.clone()),
        (was.source_roots.join("\n"), now.source_roots.join("\n")),
        (was.company_name.clone(), now.company_name.clone()),
        (
            was.people_roster_source.clone(),
            now.people_roster_source.clone(),
        ),
    ];
    for (field, (old, new)) in s.hex.shell.kb_fields.iter_mut().zip(pairs) {
        if field.text == old {
            *field = TextEdit::new(new);
        }
    }
    s.hex.shell.kb_base = Some(fresh);
}
fn kb_save_error(error: &std::io::Error) -> String {
    error
        .get_ref()
        .and_then(|e| e.downcast_ref::<sidenote::core::config::KnowledgeBaseSaveError>())
        .map(ToString::to_string)
        .unwrap_or_else(|| "Could not save knowledge base. Reload Settings and try again.".into())
}
fn knowledge_base(s: &State, k: &Kit, p: Palette) -> El {
    let kb = edited_kb(s);
    let field_kit = row_field_kit(k, p);
    let mut body = col()
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .child(roles::SMALL.wrap(
            "Daily check reads these sources from your repository. Use a Markdown file for the people roster. These settings stay on this device.",
            p.soft,
        ));
    for (index, label) in [
        "Repository folder",
        "Revision",
        "Source folders (one per line)",
        "Company name",
        "People roster file",
    ]
    .into_iter()
    .enumerate()
    {
        let control = if index == 2 {
            TextArea::new(&s.hex.shell.kb_fields[index])
                .label(label)
                .auto_grow(2, 5)
                .on_edit(move |s: &mut State| &mut s.hex.shell.kb_fields[index])
                .build(&field_kit)
        } else {
            let input = TextInput::new(&s.hex.shell.kb_fields[index])
                .height(30.0)
                .label(label)
                .placeholder(if index == 1 { "origin/main" } else { "" });
            let input = if index == 3 {
                input.on_line_edit(move |s: &mut State| &mut s.hex.shell.kb_fields[index])
            } else {
                input.on_edit(move |s: &mut State| &mut s.hex.shell.kb_fields[index])
            };
            input.build(&field_kit)
        };
        body = body.child(
            col()
                .w_full()
                .gap(5.0)
                .child(roles::CONTROL.wrap(label, p.ink))
                .child(
                    control
                        .key(format!("kb-field-{index}"))
                        .w_full()
                        .min_w(0.0)
                        .border(1.0, field_kit.c.border_strong),
                ),
        );
    }
    let reason = if kb.is_empty() {
        "Not configured. Add a repository, revision and source folders to use daily check."
    } else {
        kb.validate()
            .err()
            .unwrap_or("Ready to save. Source paths are relative to the repository.")
    };
    body = body.child(roles::SMALL.wrap(reason, p.soft).key("kb-validation"));
    if !kb.people_roster_source.trim().is_empty()
        && let Some(diagnostic) = &s.people.affiliations.notice
    {
        body = body.child(
            roles::SMALL
                .wrap(diagnostic, p.soft)
                .key("kb-roster-notice")
                .role("status"),
        );
    }
    if let Some(error) = &s.hex.shell.kb_error {
        body = body.child(roles::SMALL.wrap(error, p.soft));
    }
    body = body.child(
        crate::ui::widgets::button(
            "Save knowledge base",
            "kb-save",
            crate::ui::widgets::ButtonRole::Primary,
            p,
        )
        .self_start()
        .button_disabled(!kb.is_empty() && kb.validate().is_err())
        .on_press(save_kb),
    );
    card("Knowledge base", body, p).key("knowledge-base")
}

const TASK_GROUPINGS: [TaskGrouping; 6] = [
    TaskGrouping::Due,
    TaskGrouping::Project,
    TaskGrouping::Meeting,
    TaskGrouping::Team,
    TaskGrouping::Status,
    TaskGrouping::Owner,
];

fn work_select(
    s: &State,
    key: &'static str,
    label: &'static str,
    options: &[&str],
    current: Option<&str>,
) -> Select {
    Select::new(key, options)
        .label(label)
        .current(current)
        .open(s.hex.select_open.as_deref() == Some(key))
        .on_toggle(move |s: &mut State| {
            s.hex.select_open = if s.hex.select_open.is_some() {
                None
            } else {
                Some(key.into())
            };
        })
        .on_close(|s: &mut State| s.hex.select_open = None)
}

fn work_tasks(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let options = ["List", "Board"];
    let current = match s.tasks.layout {
        TasksLayout::List => "List",
        TasksLayout::Board => "Board",
    };
    let select = fit_select(
        s,
        Select::new("work-tasks-layout-select", &options)
            .label("Tasks open as")
            .current(Some(current))
            .open(s.hex.select_open.as_deref() == Some("work-tasks-layout-select"))
            .on_toggle(|s: &mut State| {
                s.hex.select_open = if s.hex.select_open.is_some() {
                    None
                } else {
                    Some("work-tasks-layout-select".into())
                };
            })
            .on_close(|s: &mut State| s.hex.select_open = None)
            .on_choose(|s: &mut State, value: &str, _| {
                let layout = if value == "Board" {
                    TasksLayout::Board
                } else {
                    TasksLayout::List
                };
                if s.save_layout(layout).is_ok() {
                    s.feature_error = None;
                    s.hex.shell.saved = Some(Instant::now() + Duration::from_secs(2));
                } else {
                    s.hex.shell.saved = None;
                    s.feature_error = Some("Could not save Tasks settings. Try again.".into());
                }
                s.hex.select_open = None;
            }),
        k,
        p,
        layer,
    );

    let grouping_options: Vec<_> = TASK_GROUPINGS
        .into_iter()
        .filter(|by| *by != TaskGrouping::Project || s.config.features.projects)
        .map(tasks::group_label)
        .collect();
    let grouping = if s.tasks.grouping_loaded {
        Ok(s.tasks.grouping)
    } else {
        s.tasks.store.load_grouping()
    };
    let grouping_failed = grouping.is_err();
    // Tasks groups by due date while Projects is off, whatever was saved.
    let grouping_current = grouping
        .ok()
        .map(|by| match by {
            TaskGrouping::Project if !s.config.features.projects => TaskGrouping::Due,
            by => by,
        })
        .map(tasks::group_label);
    let grouping_select = fit_select(
        s,
        work_select(
            s,
            "work-tasks-grouping-select",
            "Group tasks by",
            &grouping_options,
            grouping_current,
        )
        .placeholder("Unavailable")
        // A queued Group menu save would land after this direct write and undo it.
        .disabled(grouping_failed || s.edit_busy)
        .on_choose(|s: &mut State, value: &str, _| {
            s.hex.select_open = None;
            if s.edit_busy {
                return;
            }
            let Some(by) = TASK_GROUPINGS
                .into_iter()
                .find(|by| tasks::group_label(*by) == value)
            else {
                return;
            };
            if s.save_grouping(by).is_ok() {
                s.feature_error = None;
                s.hex.shell.saved = Some(Instant::now() + Duration::from_secs(2));
            } else {
                s.hex.shell.saved = None;
                s.feature_error = Some("Could not save Tasks settings. Try again.".into());
            }
            s.hex.select_open = None;
        }),
        k,
        p,
        layer,
    );

    let who_current = if s.tasks.who == Who::Mine && s.tasks.include_unassigned {
        "Mine + unassigned"
    } else if s.tasks.who == Who::Mine {
        "Mine"
    } else {
        "Everyone"
    };
    let who_select = fit_select(
        s,
        work_select(
            s,
            "work-tasks-who-select",
            "Show",
            &["Everyone", "Mine", "Mine + unassigned"],
            Some(who_current),
        )
        .on_choose(|s: &mut State, value: &str, _| {
            let (who, include_unassigned) = match value {
                "Mine" => (Who::Mine, false),
                "Mine + unassigned" => (Who::Mine, true),
                _ => (Who::Everyone, false),
            };
            s.tasks.who = who;
            s.tasks.include_unassigned = include_unassigned;
            if s.save_task_audience().is_ok() {
                s.feature_error = None;
                s.hex.shell.saved = Some(Instant::now() + Duration::from_secs(2));
            } else {
                s.hex.shell.saved = None;
                s.feature_error = Some("Could not save Tasks settings. Try again.".into());
            }
            s.hex.select_open = None;
        }),
        k,
        p,
        layer,
    );

    let grouping_help = if grouping_failed {
        "Could not read this setting."
    } else {
        "Choose how tasks are grouped."
    };
    let rows = [
        (
            "work-tasks-layout",
            "Tasks open as",
            "Choose whether Tasks opens as a list or a board.",
            select,
        ),
        (
            "work-tasks-grouping",
            "Group tasks by",
            grouping_help,
            grouping_select,
        ),
        (
            "work-tasks-who",
            "Show",
            "Choose whose tasks are shown.",
            who_select,
        ),
    ];
    card(
        "Tasks",
        col().w_full().children(
            rows.into_iter().map(|(key, name, help, control)| {
                setting_row(s, key, name, help, control, false, p)
            }),
        ),
        p,
    )
}

fn privacy(s: &State, k: &Kit, p: Palette) -> El {
    ai_notes::section(s, k, p, ai_notes::Part::Privacy)
}

fn body(
    s: &State,
    k: &Kit,
    p: Palette,
    system_dark: bool,
    layer: &mut Vec<El>,
    page: Page,
    tab: usize,
) -> El {
    match (page, tab) {
        (Page::Experimental, _) => col().w_full().mt(18.0).child(
            panel(p).children(
                AppFeature::EXPERIMENTAL
                    .into_iter()
                    .filter(|test| !is_general_feature(*test))
                    .map(|test| feature(s, k, test, test.name(), test.description(), p)),
            ),
        ),
        (Page::Tasks, _) => work_tasks(s, k, p, layer),
        (Page::General, _) => col()
            .w_full()
            .child(ai_notes::section(s, k, p, ai_notes::Part::Identity))
            .child(card(
                "Features",
                col()
                    .w_full()
                    .children(GENERAL_FEATURES.into_iter().map(|feat| {
                        feature(s, k, feat, feat.name(), feature_description(feat), p)
                    })),
                p,
            ))
            .child(card(
                "Import meetings",
                import::section(s, p)
                    .key(import::KEY)
                    .fill(highlight(s, import::KEY, p)),
                p,
            )),
        (Page::Meetings, 0) => col()
            .w_full()
            .child(ai_notes::section(s, k, p, ai_notes::Part::Summaries))
            .child(advanced(
                s,
                ai_notes::section(s, k, p, ai_notes::Part::Scripts),
                p,
            ))
            .child(hex_summaries(s, k, p, layer)),
        (Page::Meetings, _) => {
            let enabled = s.config.features.enabled(AppFeature::DailyCheck);
            let open = s.hex.shell.kb_open;
            let daily_check_row = if s.config.features.memory {
                feature(
                    s,
                    k,
                    AppFeature::DailyCheck,
                    "Daily check",
                    "Sidenote checks your meeting knowledge for gaps and conflicts each day.",
                    p,
                )
            } else {
                daily_check_needs_memory(s, k, p)
            };
            col()
                .w_full()
                .mt(roles::SECTION_TOP)
                .child(panel(p).child(daily_check_row))
                .children((!enabled).then(|| {
                    cards::fold_control("Configure knowledge base", "knowledge-base-fold", open, p)
                        .mt(12.0)
                        .on_press(|s: &mut State| s.hex.shell.kb_open = !s.hex.shell.kb_open)
                }))
                .children((enabled || open).then(|| knowledge_base(s, k, p)))
        }
        (Page::Prompts, _) => super::super::prompt_library::view(s, p),
        (Page::People, _) => people::view(s, k, p),
        (Page::Helpers, 0) => agents::view(s, k, p, layer),
        (Page::Helpers, _) => col()
            .w_full()
            .child(
                super::super::models::view(s, p, rune::el())
                    .key("speech-models")
                    .fill(highlight(s, "speech-models", p)),
            )
            .children(s.config.features.indic_engine.then(|| {
                crate::ui::widgets::action("Choose meeting languages", p)
                    .key("speech-language-link")
                    .self_start()
                    .on_press(|_: &mut State, tx: &mut Tx| follow_link(tx, Page::Hex, 0))
            }))
            .children(s.config.features.indic_engine.then(|| advanced(
                s,
                col()
                    .w_full()
                    .child(card(
                        "Language handling",
                        meeting_languages::section(s, k, p, layer),
                        p,
                    ))
                    .child(super::super::models::advanced(s, p)),
                p,
            ))),
        (Page::Hex, 0) => {
            let engine_body = engine::body(s, k, p, layer);
            #[cfg(windows)]
            let engine_body = engine_body.child(host::card(s, k, p));
            col()
                .w_full()
                .child(card(
                    "Built-in recorder",
                    recording_engine_status(s, p),
                    p,
                ))
                .child(recorder_words::card(s, k, p))
                .child(engine_body)
                .children(s.config.features.indic_engine.then(|| {
                    panel(p)
                        .mt(roles::SECTION_TOP)
                        .child(super::super::models::language_picker(s, k, p))
                }))
                .child(card(
                    "Hex · Names and terms",
                    vocabulary(s, k, p),
                    p,
                ))
                .children(
                    s.hex
                        .setting(PROXY_SIGN_IN)
                        .filter(|st| offers_proxy_sign_in(st))
                        .map(|st| {
                            card(
                                "Hex · Downloads",
                                super::setting_row(s, k, st, place(st), p, layer),
                                p,
                            )
                        }),
                )
                .children(hex_import_card(p))
        }
        (Page::Hex, 1) => col()
            .w_full()
            .child(card(
                "Microphone and audio",
                recording_microphone(s, k, p, layer),
                p,
            ))
            .children(has_hex_rows(s, page, tab, false).then(|| {
                card(
                    "Hex · Microphone",
                    hex_rows(s, k, p, layer, page, tab, false),
                    p,
                )
            })),
        (Page::Hex, 2) => col()
            .w_full()
            .children(s.hex.setting("meetings.providers").map(|st| {
                card(
                    "Hex · Call apps",
                    readable::providers(s, k, st, p, layer),
                    p,
                )
            }))
            .children(has_hex_rows(s, page, tab, false).then(|| {
                card(
                    "Hex · Call detection",
                    hex_rows(s, k, p, layer, page, tab, false),
                    p,
                )
            })),
        (Page::Hex, _) => col()
            .w_full()
            .child(card(
                "Meeting recording",
                col()
                    .w_full()
                    .children(recording_calls(s, k, p))
                    .child(recording_no_speech(s, k, p))
                    .child(recording_label_speakers(s, k, p))
                    .child(recording_live_transcript(s, k, p))
                    .children(SHOWS_PILL.then(|| recording_pill_captures(s, k, p))),
                p,
            ))
            .children(has_hex_rows(s, page, tab, false).then(|| {
                card(
                    "Hex · Meeting recording",
                    hex_rows(s, k, p, layer, page, tab, false),
                    p,
                )
            }))
            .children(has_hex_rows(s, page, tab, true).then(|| {
                advanced(
                    s,
                    card(
                        "Hex · Recording compatibility",
                        hex_rows(s, k, p, layer, page, tab, true),
                        p,
                    ),
                    p,
                )
            })),
        (Page::Appearance, 1) => col()
            .w_full()
            .child(colours::tab(s, k, p, system_dark, layer)),
        (Page::Appearance, 2) => col()
            .w_full()
            .child(look_shape::tab(s, k, p, layer)),
        (Page::Appearance, _) => col()
            .w_full()
            .child(appearance::mode_picker(s, k, p, system_dark))
            .children(has_hex_rows(s, page, tab, false).then(|| {
                card(
                    "Hex · Preferences",
                    hex_rows(s, k, p, layer, page, tab, false),
                    p,
                )
            })),
        (Page::Sync, _) => col()
            .w_full()
            .child(sync_page(s, k, p))
            .child(named_folder(s, k, p)),
        // The page title already says "Connected apps" and the page has only this section.
        (Page::ConnectedApps, _) => col().w_full().min_w(0.0).mt(18.0).child(panel(p).child(super::super::mcp_connect::section(s, p).key("mcp-connect").fill(highlight(s, "mcp-connect", p)).w_full())),
        (Page::Privacy, _) => col()
            .w_full()
            .child(privacy(s, k, p))
            .children(Page::ConnectedApps.visible(CHANNEL).then(|| {
                col()
                    .w_full()
                    .min_w(0.0)
                    .mt(roles::GROUP_TOP)
                    .gap(roles::SECTION_GAP)
                    .child(
                        roles::SMALL
                            .wrap("Connected apps can read meetings, typed notes, tasks and memory, and send them to their AI provider.", p.soft)
                            .w_full()
                            .min_w(0.0),
                    )
                    .child(
                        row().w_full().min_w(0.0).child(
                            crate::ui::widgets::link("Manage connected apps", p)
                                .key("privacy-connected-apps")
                                .label("Manage connected apps")
                                .shrink()
                                .min_h(32.0)
                                .px(0.0)
                                .py(7.0)
                                .focus_ring(2.0, 2.0, p.accent)
                                .on_press(|_: &mut State, tx: &mut Tx| {
                                    follow_link(tx, Page::ConnectedApps, 0);
                                }),
                        ),
                    )
            }))
            .children(has_hex_rows(s, page, 0, false).then(|| {
                card(
                    "Hex · Retention and files",
                    hex_rows(s, k, p, layer, page, 0, false),
                    p,
                )
            })),
        (Page::Updates, _) => registry::render_updates(s, p, registry::APPLICATION_KEY),
        (Page::Diagnostics, _) => col()
            .w_full()
            .key("helper-advanced")
            .child(crate::ui::response_times::section(p))
            .child(labs(s, k, p, layer))
            .child(ai_notes::section(s, k, p, ai_notes::Part::Advanced))
            .child(card(
                "Update source",
                registry::render_updates(s, p, registry::SOURCE_KEY)
                    .key(registry::SOURCE_KEY)
                    .padding(14.0),
                p,
            ))
            .children(has_hex_rows(s, page, 0, false).then(|| {
                card(
                    "Hex · Diagnostics",
                    hex_rows(s, k, p, layer, page, 0, false),
                    p,
                )
            })),
    }
}
fn named_folder(s: &State, k: &Kit, p: Palette) -> El {
    let open = s.hex.shell.advanced.contains(Page::Sync.name());
    let mut out = col().w_full().mt(18.0).child(
        crate::ui::cards::fold_control(
            if s.hex.shell.relay.enabled {
                "Advanced"
            } else {
                "Folder location"
            },
            "settings-advanced",
            open,
            p,
        )
        .on_press(|s: &mut State| {
            if !s.hex.shell.advanced.remove(Page::Sync.name()) {
                s.hex.shell.advanced.insert(Page::Sync.name());
            }
        }),
    );
    if open {
        out = out.child(card(
            "Sync folder",
            roles::SMALL
                .wrap(s.store.root.display().to_string(), p.ink)
                .key("sync-folder")
                .padding(14.0),
            p,
        ));
        if s.hex.shell.relay.enabled {
            out = out.child(card("Relay address", relay_address(s, k, p), p));
        }
    }
    out
}
fn floating_notice(content: El, variant: crate::ui::kit::notice::NoticeVariant, p: Palette) -> El {
    crate::ui::kit::notice::notice_surface(variant, p).child(content)
}
/// The recorder's page note with what failed named first, for pages that are not about recording.
fn recorder_problem(s: &State, text: &str) -> String {
    let recorder = super::recorder_state(s);
    if text == recorder.guidance() && text != recorder.label() {
        format!("{}. {text}", recorder.label())
    } else {
        text.into()
    }
}
/// The recorder's page note as a notice. Fix opens the Engine tab, which holds the speech model download, so that tab shows no action.
fn recorder_notice(s: &State, tab: usize, text: &str, p: Palette) -> El {
    use super::{RecorderAction, RecorderState};
    use crate::ui::kit::notice::{NoticeVariant, notice};
    let recorder = super::recorder_state(s);
    let turn_on = recorder == RecorderState::NeedsAttention(RecorderAction::TurnOn);
    let action = recorder
        .action_label()
        .filter(|_| turn_on || tab != 0)
        .map(|label| {
            crate::ui::widgets::action(label, p)
                .key("meetings-recorder-notice-action")
                .on_press(move |s: &mut State| {
                    if turn_on {
                        s.enable_hex_meetings();
                    }
                    navigate(s, Page::Hex, if turn_on { 3 } else { 0 });
                })
        });
    let variant = match recorder {
        RecorderState::NeedsAttention(_) => NoticeVariant::Problem,
        RecorderState::Ready | RecorderState::SettingUp => NoticeVariant::Info,
    };
    let body = (text != recorder.label()).then_some(text);
    notice(None, recorder.label(), body, action, variant, p)
        .key("meetings-recorder-notice")
        .mt(crate::ui::kit::tokens::Space::X12)
}
pub fn pane(
    s: &State,
    k: &Kit,
    p: Palette,
    sidebar_k: &Kit,
    sidebar_p: Palette,
    system_dark: bool,
    layer: &mut Vec<El>,
) -> El {
    let (page, tab) = active(s);
    let narrow = s.app_w.get() < DRAWER_AT;
    let gutter = if narrow { 16.0 } else { 40.0 };
    let pane_width = PAGE_COLUMN + 2.0 * gutter;
    let drawer = drawer_open(s);
    let header_layer = layer.len();
    let page_note = super::page_note(s);
    let recording_dock = super::super::ask::recording_dock(s, p);
    let bottom_clearance = recording_dock.is_some();
    let mut guidance = None;
    let mut notices = Vec::new();
    if s.hex.settings_status_pending && page != Page::Hex {
        notices.push(floating_notice(
            roles::SMALL
                .wrap(super::RecorderState::SettingUp.label(), p.soft)
                .role("status")
                .key("settings-hex-check"),
            crate::ui::kit::notice::NoticeVariant::Info,
            p,
        ));
    } else if let Some(text) = page_note.as_deref() {
        match page {
            Page::Hex if text == super::recorder_state(s).guidance() => {
                guidance = Some(recorder_notice(s, tab, text, p));
            }
            Page::Hex | Page::Appearance => notices.push(floating_notice(
                roles::SMALL
                    .medium()
                    .wrap(recorder_problem(s, text), p.warn)
                    .wrap_anywhere()
                    .role("alert"),
                crate::ui::kit::notice::NoticeVariant::Problem,
                p,
            )),
            _ => {}
        }
    }
    if let Some(problem) = s.hex.settings_note {
        notices.push(floating_notice(
            roles::SMALL.medium().wrap(problem, p.warn).role("alert"),
            crate::ui::kit::notice::NoticeVariant::Problem,
            p,
        ));
    }
    let relay_error = s.hex.shell.relay_error.as_ref();
    for problem in s
        .feature_error
        .iter()
        .chain(relay_error.filter(|_| page == Page::Sync))
    {
        notices.push(floating_notice(
            roles::SMALL.wrap(problem, p.warn).role("alert"),
            crate::ui::kit::notice::NoticeVariant::Problem,
            p,
        ));
    }
    let notice_bottom = if bottom_clearance { 88.0 } else { 16.0 };
    let dock_padding = bottom_clearance && notices.is_empty();
    let doc = col()
        .key("hex-top")
        .w_full()
        .max_w(pane_width)
        .px(gutter)
        .pb(if dock_padding { 108.0 } else { 40.0 })
        .children(guidance)
        .child(body(s, k, p, system_dark, layer, page, tab));
    if drawer {
        let top = Some(crate::ui::TITLEBAR_H);
        layer.push(
            rune::el()
                .key("settings-modal-host")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .transition(motion::scrim())
                .child(
                    rune::el()
                        .key("settings-scrim")
                        .role("none")
                        .pin(Some(0.0), top, Some(0.0), Some(0.0))
                        .fill(p.scrim)
                        .on_press(close_drawer),
                )
                .child(
                    settings_list(s, sidebar_k, sidebar_p, nav::open_width(s), false)
                        .key("settings-drawer")
                        .role("dialog")
                        .label("Settings pages")
                        .pin(Some(0.0), top, None, Some(0.0))
                        .transition(motion::drawer())
                        .focus_return("sidebar-toggle")
                        .modal_tx(true, |s, tx| {
                            if !nav::dismiss_titlebar_start_notice(s, tx) {
                                close_drawer(s);
                            }
                        })
                        .key_layer(|s: &mut State, e: &KeyEvent, tx: &mut Tx| {
                            let _ = s;
                            if e.key == Key::Tab
                                && !e.mods.ctrl
                                && !e.mods.cmd
                                && !e.mods.alt
                                && !e.mods.logo
                                && !tx.focus_within("settings-drawer")
                            {
                                tx.focus("settings-back", true);
                                return true;
                            }
                            false
                        })
                        .modal_scope("settings-modal-host"),
                ),
        );
    }
    if narrow {
        // Rune makes nodes behind a modal inert. Keep the header above the drawer when open,
        // and below the page's own popovers otherwise.
        let index = if drawer { layer.len() } else { header_layer };
        let mut recovery = Vec::new();
        let header =
            crate::ui::page_header(s, p, sidebar_p, true, &mut recovery).absolute(0.0, 0.0);
        layer.splice(index..index, std::iter::once(header).chain(recovery));
    }
    col()
        .key("hex-pane")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .children(super::super::widgets::page_notices(
            (page == Page::Sync)
                .then(|| super::super::relay::status_banner(s, p))
                .flatten(),
        ))
        .child(
            col().w_full().items_center().child(
                col()
                    .w_full()
                    .max_w(pane_width)
                    .px(gutter)
                    .children(narrow.then(|| {
                        row().w_full().items_center().mt(12.0).child(
                            settings_back(p)
                                .key("settings-header-back")
                                .w(76.0)
                                .fill(Color::TRANSPARENT),
                        )
                    }))
                    .children(s.hex.shell.saved.map(|_| {
                        roles::SMALL.line("Saved", p.ok).role("status").pin(
                            None,
                            Some(if narrow { 12.0 } else { 8.0 }),
                            Some(gutter),
                            None,
                        )
                    }))
                    .child(
                        rune::text(page.name())
                            .font(crate::ui::theme::display(crate::ui::theme::PAGE_TITLE).lh(32.0))
                            .color(p.ink)
                            .wrap()
                            .key("settings-title")
                            .mt(roles::SECTION_TOP),
                    )
                    .children(
                        page.subtitle()
                            .map(|line| roles::META.wrap(line, p.faint).mt(Space::X4)),
                    )
                    .children(
                        (page != Page::People && !page.tabs().is_empty())
                            .then(|| tab_bar(s, p, page, tab)),
                    )
                    .pb(4.0),
            ),
        )
        .child(if page == Page::Prompts {
            // The prompt library is a list and an editor that fill the window. They scroll on
            // their own, so the page around them does not.
            col().w_full().grow(1.0).min_h(0.0).items_center().child(
                doc.grow(1.0)
                    .min_h(0.0)
                    .pb(if dock_padding { 84.0 } else { 16.0 }),
            )
        } else {
            super::super::widgets::scroll(col().w_full().items_center().child(doc), "hex-scroll")
                .scroll_margin(Space::X16)
        })
        .children((!notices.is_empty()).then(|| {
            col()
                .key("settings-notices")
                .w_full()
                .mt(8.0)
                .mb(notice_bottom)
                .items_center()
                .child(
                    col()
                        .w_full()
                        .max_w(pane_width)
                        .px(gutter)
                        .gap(crate::ui::kit::tokens::Space::X8)
                        .children(notices),
                )
        }))
        .children(recording_dock)
}
pub fn on_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if e.key == Key::Tab
        && std::mem::take(&mut s.hex.shell.tab_into_result)
        && e.mods == rune::Mods::default()
        && tx.focused().is_none()
        && !drawer_open(s)
    {
        tx.focus("hex-top", true);
        return true;
    }
    if e.key == Key::Escape && drawer_open(s) {
        close_drawer(s);
        tx.blur();
        return true;
    }
    if active(s).0 == Page::Prompts && super::super::prompt_library::on_key(s, e, tx) {
        return true;
    }
    if active(s).0 == Page::Appearance && appearance::on_key(s, e, tx) {
        return true;
    }
    if e.key == Key::Escape {
        if s.hex.select_open.take().is_some() {
        } else if !s.hex.filter.text.is_empty() {
            s.hex.filter = TextEdit::default();
            tx.blur();
        } else {
            back(s, tx);
            tx.blur();
        }
        return true;
    }
    if e.key == Key::Tab && e.mods.ctrl {
        let (page, tab) = active(s);
        if page != Page::People && !page.tabs().is_empty() {
            let delta = if e.mods.shift { -1 } else { 1 };
            let step = |tab| (tab as isize + delta).rem_euclid(page.tabs().len() as isize) as usize;
            let mut next = step(tab);
            if !tab_visible(s, page, next) {
                next = step(next);
            }
            navigate(s, page, next);
            tx.blur();
            return true;
        }
    }
    false
}

pub fn scene_status(s: &mut State, pending: bool) {
    scene(s, "settings-engine");
    s.hex.shell.engine.unused_open = false;
    s.hex_status_at(
        Err(HexError::Timeout),
        Instant::now() - Duration::from_secs(20),
    );
    s.hex.settings_status_pending = pending;
    s.hex.settings_status_at = Some(Instant::now());
}

/// Synthetic scenes run only with the render harness's isolated state.
pub fn scene(s: &mut State, name: &str) {
    assert!(super::super::isolated());
    if name.starts_with("settings-kb-") {
        super::super::notes_scene::prepare(s);
        s.config.features.memory = true;
        s.hex_open = true;
        s.config.knowledge_base = sidenote::core::config::KnowledgeBase::default();
        if name != "settings-kb-empty" {
            s.config.knowledge_base.repo_path = "E:/example/kb".into();
            s.config.knowledge_base.revision = if name == "settings-kb-invalid" {
                "main"
            } else {
                "origin/main"
            }
            .into();
            s.config.knowledge_base.source_roots = vec!["docs".into(), "handbook".into()];
            s.config.knowledge_base.company_name = "Example company".into();
            s.config.knowledge_base.people_roster_source = "people/roster.md".into();
        }
        load_kb(s);
        navigate(s, Page::Meetings, 1);
        s.hex.shell.kb_open = true;
        if name == "settings-kb-merge-error" {
            s.hex.shell.kb_error = Some(
                "Could not save knowledge base after merging other saved changes. Enter the repository folder. Reload Settings and try again."
                    .into(),
            );
        }
        return;
    }
    super::super::notes_scene::settings(s, "scripts");
    if name != "settings-experimental" {
        s.config.features.memory = true;
    }
    super::super::models::scene(s, "empty");
    super::super::scene_agents(s, super::super::ALL_AGENTS);
    s.refresh_ask_model_input();
    s.ai_notes.name = TextEdit::new("Ravi Menon");
    if let Some(settings) = &mut s.ai_notes.settings {
        settings.your_name = "Ravi Menon".into();
        settings.engine = "app".into();
    }
    let (page, tab) = match name.trim_end_matches("-expanded") {
        "settings-general" | "settings-import" => (Page::General, 0),
        "settings-experimental" => (Page::Experimental, 0),
        "settings-work-tasks" => (Page::Tasks, 0),
        "settings-recording" => (Page::Hex, 3),
        "settings-summaries" => (Page::Meetings, 0),
        "settings-tasks" => (Page::Meetings, 1),
        "settings-engine" | "settings-engine-invalid" | "settings-engine-notes-error" => {
            (Page::Hex, 0)
        }
        "settings-prompts"
        | "settings-prompts-edited"
        | "settings-prompts-diff"
        | "settings-prompts-sort"
        | "settings-prompts-redo"
        | "settings-prompts-conflict"
        | "settings-prompts-readonly" => (Page::Prompts, 0),
        "settings-people" => (Page::People, 0),
        "people-our-team" | "people-team-editor" | "people-search" => (Page::People, 0),
        "people-external" => (Page::People, 1),
        "people-import" => (Page::People, 2),
        "settings-hex"
        | "settings-hex-setup"
        | "settings-hex-installing"
        | "settings-hex-install-failed"
        | "settings-hex-installed"
        | "settings-hex-start-failed"
        | "settings-hex-stale"
        | "settings-hex-update"
        | "settings-hex-meetings-off"
        | "settings-hex-meetings-enable" => (Page::Hex, 0),
        "settings-helpers" | "settings-helpers-expanded" => (Page::Helpers, 0),
        "settings-mcp-added" | "settings-mcp-mixed" | "settings-mcp-none" => {
            (Page::ConnectedApps, 0)
        }
        "settings-speech" => (Page::Helpers, 1),
        "settings-helper-advanced" => (Page::Diagnostics, 0),
        "settings-privacy" => (Page::Privacy, 0),
        "settings-diagnostics" => (Page::Diagnostics, 0),
        "settings-appearance" => (Page::Appearance, 0),
        "settings-sync" => (Page::Sync, 0),
        "settings-updates" => (Page::Updates, 0),
        "settings-search" => (Page::Hex, 0),
        _ => panic!("Unknown Settings scene"),
    };
    if page == Page::Updates {
        super::super::updates::settings_fixture(s);
    }
    if name.starts_with("settings-engine") {
        engine::scene_config(&mut s.config);
        s.config.notes = s.ai_notes.settings.clone();
    }
    let open_directory = matches!(
        name.trim_end_matches("-expanded"),
        "people-our-team"
            | "people-team-editor"
            | "people-search"
            | "people-external"
            | "people-import"
    );
    if open_directory {
        s.open_people_tab(tab);
    } else {
        navigate(s, page, tab);
    }
    if name == "settings-import" {
        import::scene(s);
    }
    if name.starts_with("settings-mcp-") {
        super::super::mcp_connect::scene(s, name);
    }
    if name.starts_with("settings-engine") {
        s.hex.shell.engine.unused_open = true;
    }
    if name == "settings-engine-invalid" {
        engine::scene_invalid(s);
    }
    if name == "settings-engine-notes-error" {
        engine::scene_notes_error(s);
    }
    if page == Page::Prompts {
        super::super::prompt_library::scene(s, name);
    }
    match name {
        "settings-hex-meetings-off" | "settings-hex-meetings-enable" => {
            let supported = name == "settings-hex-meetings-enable";
            let state = s.hex.status.as_mut().unwrap().as_mut().unwrap();
            state.version = "3.4.0".into();
            *state.labs = sidenote::hex_labs::Snapshot::status(&serde_json::json!({
                "features": {"meetings": false}, "labs": []
            }));
            s.hex.installation = sidenote::hex_install::Installation::Installed {
                version: "3.4.0".into(),
                exe: "fixture/hex.exe".into(),
            };
            if supported {
                s.hex.install = sidenote::hex_install::State::Complete;
            }
            let support = if supported {
                Support::Supported
            } else {
                Support::Unsupported
            };
            for feature in [Feature::SettingsGet, Feature::SettingsSet] {
                s.hex.caps.as_mut().unwrap().insert(feature, support);
            }
            s.hex
                .settings
                .retain(|setting| setting.key != "meetings.enabled");
            s.hex.settings.push(serde_json::from_value(serde_json::json!({
                "key": "meetings.enabled", "value": false, "kind": "bool", "writable": true, "available": true
            })).unwrap());
            // The manual setup row appears after two automatic attempts have failed.
            s.hex.meetings_auto_failures = 2;
        }
        // Hex answered once, then went quiet past the freshness limit: unknown, not stopped.
        "settings-hex-stale" | "settings-hex-update" => {
            let mut good = s.hex.status.as_ref().unwrap().as_ref().unwrap().clone();
            s.hex.installation = sidenote::hex_install::Installation::Installed {
                version: "0.0.0-dev-1085".into(),
                exe: "fixture/hex.exe".into(),
            };
            if name == "settings-hex-update" {
                good.version = "0.0.0-dev-1083".into();
                s.hex.caps_version = Some(good.version.clone());
                s.hex.status = Some(Ok(good));
            } else {
                s.hex_status_at(Ok(good), Instant::now() - Duration::from_secs(11));
            }
        }
        "settings-hex-setup"
        | "settings-hex-installing"
        | "settings-hex-install-failed"
        | "settings-hex-installed"
        | "settings-hex-start-failed" => {
            use sidenote::hex_install::{Installation, State};
            s.hex.status = Some(Err(HexError::HexNotRunning));
            s.hex.installation = Installation::Missing;
            s.hex.install = match name {
                "settings-hex-installing" => State::Downloading {
                    bytes: 12_000_000,
                    total: 48_000_000,
                },
                "settings-hex-install-failed" => {
                    State::Failed("Could not download Hex. Check your connection and try again.")
                }
                "settings-hex-installed" | "settings-hex-start-failed" => {
                    s.hex.installation = Installation::Installed {
                        version: "3.4.0".into(),
                        exe: "fixture/hex.exe".into(),
                    };
                    State::Complete
                }
                _ => State::Idle,
            };
        }
        _ => {}
    }
    if name == "people-team-editor"
        && let Some(team) = s.tasks.teams.teams.first().cloned()
    {
        super::super::teams::open(s, Some(team));
    }
    if name == "people-search" {
        s.people.search = TextEdit::new("Alex");
    }
    if name.ends_with("-expanded") {
        s.hex.shell.advanced.insert(page.name());
        s.ai_notes.model_open = true;
        s.connection.show_details = true;
        s.connection.show_all = true;
        s.hex.open_groups.insert("hex-summaries");
        if page == Page::Hex && tab == 0 {
            s.hex.open_groups.insert("languages");
            s.hex.open_groups.insert("vocabulary-edit");
            s.hex.shell.recorder_words.allowed_open = true;
            s.hex.shell.recorder_words.words_open = true;
        }
    }
}
#[cfg(test)]
pub(in crate::ui) mod tests {
    use super::*;
    use crate::ui::isolated_process;
    use sidenote::core::ThemeMode;

    mod design_tests;

    #[test]
    fn daily_check_keeps_configuration_reachable_while_off() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.memory = true;
        state.config.features.daily_check = false;
        state.hex_open = true;
        state.hex.settings_status_pending = true;
        navigate(&mut state, Page::Meetings, 1);
        let destination = index(&state)
            .into_iter()
            .find(|item| item.key == "knowledge-base")
            .unwrap();
        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            (1280.0, 900.0),
            rune::Env::default(),
        );
        rt.frame(0.0);
        assert!(rt.find("knowledge-base-fold").is_some());
        assert!(rt.find("kb-field-0").is_none());
        rt.update(|s, _| jump(s, destination));
        rt.frame(0.016);
        assert!(rt.find("kb-field-0").is_some());
    }

    #[test]
    fn recording_settings_never_offer_to_install_or_repair_hex() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.hex_open = true;
        state.hex.status = Some(Err(HexError::HexNotRunning));
        state.hex.installation = sidenote::hex_install::Installation::Missing;
        navigate(&mut state, Page::Hex, 0);
        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            (1280.0, 900.0),
            rune::Env::default(),
        );
        rt.frame(0.0);
        for key in [
            "hex-install",
            "hex-setup",
            "hex-setup-unavailable",
            "hex-unavailable-reason",
            "recorder-choice-row",
        ] {
            assert!(rt.find(key).is_none(), "{key}");
        }
        for text in rt.elements().iter().filter_map(|e| e.text.as_deref()) {
            let lower = text.to_lowercase();
            if lower.contains("hex") {
                assert!(!lower.contains("install"), "{text}");
                assert!(!lower.contains("repair"), "{text}");
            }
        }
    }

    #[test]
    fn recording_page_shows_builtin_controls_without_a_recorder_picker() {
        crate::test_paths::isolate();
        let mut state = State::new();
        super::super::super::models::scene(&mut state, "empty");
        navigate(&mut state, Page::Hex, 0);
        let rt = settings_runtime(state, (1334.0, 900.0));
        for key in ["recorder-native-note", "recorder-gguf-row"] {
            assert!(rt.find(key).is_some(), "{key}");
        }
        for key in [
            "recorder-choice-row",
            "recorder-options",
            "recorder-hex",
            "recorder-native",
        ] {
            assert!(rt.find(key).is_none(), "{key}");
        }
        let elements = rt.elements();
        assert!(
            elements.iter().any(|e| {
                e.key.as_deref() == Some("settings-title") && e.text.as_deref() == Some("Recording")
            }),
            "the sidebar slot is the Recording page"
        );
    }

    #[test]
    fn recording_rows_are_indexed_on_the_recording_page() {
        let entries = app_index();
        for (key, query, tab) in [
            ("recorder-microphone-row", "microphone", 1),
            ("recorder-system-audio-row", "system audio", 1),
            ("recorder-no-speech-row", "no speech", 3),
            ("offer-calls-row", "teams", 3),
            ("call-end-row", "call ended", 3),
            ("recorder-gguf-row", "speech model", 0),
            ("recorder-native-note", "readiness", 0),
        ] {
            let destination = entries
                .iter()
                .find(|destination| destination.key == key)
                .unwrap_or_else(|| panic!("missing {key}"));
            assert_eq!((destination.page, destination.tab), (Page::Hex, tab));
            assert!(matches(destination, query), "{query}");
        }
        for key in ["legacy-hex-models", "recorder-choice-row"] {
            assert!(
                entries.iter().all(|destination| destination.key != key),
                "{key}"
            );
        }
    }

    #[test]
    fn hex_meeting_detection_requires_a_manifest_in_a_meeting_folder() {
        let root = tempfile::tempdir().unwrap();
        assert!(!hex_meetings_exist_in(root.path()));
        let meeting = root.path().join("1700000000000-1");
        std::fs::create_dir(&meeting).unwrap();
        assert!(!hex_meetings_exist_in(root.path()));
        std::fs::write(meeting.join("manifest.json"), br#"{"status":"complete"}"#).unwrap();
        assert!(hex_meetings_exist_in(root.path()));
    }

    #[test]
    fn settings_list_rows_and_tabs_use_the_compact_heights() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.open_hex();
        navigate(&mut state, Page::Meetings, 0);
        let mut rt = rune::Runtime::with_text(
            state,
            crate::ui::view,
            (1280.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(
                crate::ui::theme::fonts(),
                (crate::ui::theme::SANS, "Inter Variable"),
            ),
        );
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let rect = |key| {
            elements
                .iter()
                .find(|element| element.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
                .rect
        };
        for (key, height) in [
            ("settings-back", 32.0),
            ("settings-page-Meetings", 32.0),
            ("settings-tabs", 28.0),
            ("settings-tab-0", 24.0),
        ] {
            assert_eq!(rect(key)[3], height, "{key}");
        }
        assert_eq!(rect("hex-filter")[2], rect("settings-sidebar")[2] - 16.0);
    }

    #[test]
    fn settings_rows_share_the_sidebar_grid_wide_and_narrow() {
        use crate::ui::kit::nav_item::{ITEM_GAP, ROW_H, ROW_RADIUS};

        for size in [(1280.0, 900.0), (390.0, 844.0)] {
            crate::test_paths::isolate();
            let mut state = State::new();
            state.open_hex();
            navigate(&mut state, Page::Meetings, 0);
            let mut rt = settings_runtime(state, size);
            let narrow = size.0 < DRAWER_AT;
            if narrow {
                tap_key(&mut rt, "sidebar-toggle");
                rt.settle_all();
                rt.frame(0.0);
            }
            let elements = rt.elements();
            let sidebar_key = if narrow {
                "settings-drawer"
            } else {
                "settings-sidebar"
            };
            let sidebar_rect = element_rect(&elements, sidebar_key);
            assert_eq!(sidebar_rect[2], nav::WIDE, "{size:?}: sidebar width");
            let direct_children = |parent: &rune::ElementInfo| {
                let path = parent.path.clone();
                elements
                    .iter()
                    .filter(|element| {
                        element
                            .path
                            .rsplit_once('/')
                            .is_some_and(|(parent_path, _)| parent_path == path)
                    })
                    .collect::<Vec<_>>()
            };
            let rows = elements
                .iter()
                .filter(|element| {
                    element.key.as_deref().is_some_and(|key| {
                        key == "settings-back" || key.starts_with("settings-page-")
                    })
                })
                .collect::<Vec<_>>();
            assert!(rows.len() > 2, "{size:?}: expected settings rows");
            for row in rows {
                let key = row.key.as_deref().unwrap_or("");
                assert_eq!(row.rect[3], ROW_H, "{size:?} {key}: row height");
                assert_eq!(row.radius, ROW_RADIUS, "{size:?} {key}: row radius");
                let kids = direct_children(row);
                assert!(kids.len() >= 2, "{size:?} {key}: icon and label");
                let icon = kids[0];
                let label = kids[1];
                assert_eq!(
                    icon.rect[0],
                    row.rect[0] + ROW_PAD,
                    "{size:?} {key}: icon x"
                );
                assert_eq!(icon.rect[2], ICON_SLOT, "{size:?} {key}: icon width");
                assert_eq!(
                    label.rect[0],
                    row.rect[0] + ROW_PAD + ICON_SLOT + ITEM_GAP,
                    "{size:?} {key}: label x"
                );
                assert_eq!(
                    label.rect[0] - row.rect[0],
                    36.0,
                    "{size:?} {key}: text starts at 36"
                );
                assert!(
                    label.rect[3] <= roles::NAV.lh + 0.5,
                    "{size:?} {key}: single line label"
                );
                assert!(
                    label.rect[0] + label.rect[2] <= row.rect[0] + row.rect[2] - ROW_PAD + 0.5,
                    "{size:?} {key}: label inside row"
                );
            }
            let base = crate::ui::theme::palette(true);
            let sidebar_p = crate::ui::theme::sidebar_palette(true, base);
            let active_row = elements
                .iter()
                .find(|element| element.key.as_deref() == Some("settings-page-Meetings"))
                .expect("active settings row");
            assert_eq!(active_row.fill, sidebar_p.sel, "{size:?}: active fill");

            rt.update(|_, tx| tx.focus("settings-back", true));
            rt.frame(0.05);
            rt.key(rune::KeyEvent {
                key: rune::Key::Tab,
                mods: rune::Mods::default(),
            });
            rt.frame(0.05);
            rt.key(rune::KeyEvent {
                key: rune::Key::Tab,
                mods: rune::Mods::default(),
            });
            rt.frame(0.05);
            let focused = rt
                .elements()
                .into_iter()
                .find(|element| element.focused)
                .expect("focus stays in settings list");
            assert!(
                focused
                    .key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("settings-page-")),
                "{size:?}: Tab moved focus to {:?}",
                focused.key
            );
            tap_key(&mut rt, "settings-page-General");
            assert_eq!(active(&rt.state).0, Page::General, "{size:?}: click active");
        }
    }

    #[test]
    fn settings_long_row_name_stays_on_one_line_and_trailing_aligns() {
        use crate::ui::kit::nav_item::ROW_H;

        let p = crate::ui::theme::palette(false);
        let view = |p: &Palette, _: &mut rune::Cx<Palette>| {
            let long_name = "A very long settings section name that must stay on one single line";
            col()
                .w(nav::WIDE - 16.0)
                .gap(ROW_GAP)
                .child(list_row(&icons::SETTINGS, long_name, false, *p).key("settings-long"))
                .child(
                    nav_item(
                        "Short",
                        Some(icons::draw(&icons::SETTINGS, ICON_SLOT, p.soft).a11y_hidden()),
                        Some(roles::META.line("4", p.faint).a11y_hidden()),
                        NavItemState::Rest,
                        true,
                        *p,
                    )
                    .key("nav-trailing-short"),
                )
                .child(
                    nav_item(
                        "Meetings",
                        Some(icons::draw(&icons::MEETINGS, ICON_SLOT, p.soft).a11y_hidden()),
                        Some(roles::META.line("12", p.faint).a11y_hidden()),
                        NavItemState::Rest,
                        true,
                        *p,
                    )
                    .key("nav-trailing-wide"),
                )
        };
        let mut rt = rune::Runtime::with_text(
            p,
            view,
            (nav::WIDE, 160.0),
            rune::Env::default(),
            rune::text::TextSystem::new(
                crate::ui::theme::fonts(),
                (crate::ui::theme::SANS, "Inter Variable"),
            ),
        );
        rt.frame(0.0);
        let elements = rt.elements();
        let direct_children = |parent: &rune::ElementInfo| {
            let path = parent.path.clone();
            elements
                .iter()
                .filter(|element| {
                    element
                        .path
                        .rsplit_once('/')
                        .is_some_and(|(parent_path, _)| parent_path == path)
                })
                .collect::<Vec<_>>()
        };
        let find = |key: &str| {
            elements
                .iter()
                .find(|element| element.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
        };
        let long = find("settings-long");
        assert_eq!(long.rect[3], ROW_H);
        let long_kids = direct_children(long);
        assert!(long_kids.len() >= 2);
        let long_label = long_kids[1];
        assert_eq!(
            long_label.text_style.as_ref().expect("settings label").size,
            12.5
        );
        assert_eq!(long_label.rect[0] - long.rect[0], 36.0);
        assert!(long_label.rect[3] <= roles::NAV.lh + 0.5);
        assert!(
            long_label.rect[0] + long_label.rect[2] <= long.rect[0] + long.rect[2] - ROW_PAD + 0.5
        );

        let short = find("nav-trailing-short");
        let wide = find("nav-trailing-wide");
        let short_trailing = direct_children(short).pop().expect("short trailing");
        let wide_trailing = direct_children(wide).pop().expect("wide trailing");
        let expected_right = short.rect[0] + short.rect[2] - ROW_PAD;
        assert!((short_trailing.rect[0] + short_trailing.rect[2] - expected_right).abs() <= 0.5);
        assert!((wide_trailing.rect[0] + wide_trailing.rect[2] - expected_right).abs() <= 0.5);
    }

    #[test]
    fn settings_row_matches_main_sidebar_row_geometry() {
        let p = crate::ui::theme::palette(false);
        let view = |p: &Palette, _: &mut rune::Cx<Palette>| {
            col()
                .w(nav::WIDE - 16.0)
                .gap(ROW_GAP)
                .child(list_row(&icons::MEETINGS, "Meetings", true, *p).key("settings-sample"))
                .child(
                    nav_item(
                        "Meetings",
                        Some(icons::draw(&icons::MEETINGS, ICON_SLOT, p.ink).a11y_hidden()),
                        None,
                        NavItemState::Selected,
                        false,
                        *p,
                    )
                    .key("main-sample"),
                )
        };
        let mut rt = rune::Runtime::with_text(
            p,
            view,
            (nav::WIDE, 120.0),
            rune::Env::default(),
            rune::text::TextSystem::new(
                crate::ui::theme::fonts(),
                (crate::ui::theme::SANS, "Inter Variable"),
            ),
        );
        rt.frame(0.0);
        let elements = rt.elements();
        let direct_children = |parent: &rune::ElementInfo| {
            let path = parent.path.clone();
            elements
                .iter()
                .filter(|element| {
                    element
                        .path
                        .rsplit_once('/')
                        .is_some_and(|(parent_path, _)| parent_path == path)
                })
                .collect::<Vec<_>>()
        };
        let find = |key: &str| {
            elements
                .iter()
                .find(|element| element.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
        };
        let settings_row = find("settings-sample");
        let main_row = find("main-sample");
        let settings_kids = direct_children(settings_row);
        let main_kids = direct_children(main_row);
        assert_eq!(settings_row.rect[2], main_row.rect[2]);
        assert_eq!(settings_row.rect[3], main_row.rect[3]);
        assert_eq!(settings_row.radius, main_row.radius);
        assert_eq!(settings_row.fill, main_row.fill);
        assert_eq!(
            settings_kids[0].rect[0] - settings_row.rect[0],
            main_kids[0].rect[0] - main_row.rect[0]
        );
        assert_eq!(settings_kids[0].rect[2], main_kids[0].rect[2]);
        assert_eq!(
            settings_kids[1].rect[0] - settings_row.rect[0],
            main_kids[1].rect[0] - main_row.rect[0]
        );
    }

    #[test]
    fn people_is_a_sidebar_page_and_search_and_back_return_to_it() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.go_meetings();
        state.config.features.people = true;
        state.sidebar_open.set(true);
        let mut rt = rune::Runtime::with_text(
            state,
            crate::ui::view,
            (1334.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(
                crate::ui::theme::fonts(),
                (crate::ui::theme::SANS, "Inter Variable"),
            ),
        );
        rt.settle_all();
        rt.frame(0.0);
        let click = |rt: &mut rune::Runtime<State>, key: &str| {
            let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.2);
        };

        assert!(
            rt.find("nav-meetings").is_some(),
            "home sidebar was not rendered"
        );
        click(&mut rt, "nav-people");
        assert!(rt.find("people-roster").is_some());
        let elements = rt.elements();
        for name in ["Our team", "External"] {
            assert!(
                elements
                    .iter()
                    .any(|e| e.role == "tab" && e.label.as_deref() == Some(name))
            );
        }

        rt.update(|s, _| s.open_people_tab(0));
        for (shift, expected) in [
            (false, 1),
            (false, 4),
            (false, 3),
            (false, 0),
            (true, 3),
            (true, 4),
            (true, 1),
            (true, 0),
        ] {
            rt.update(|s, tx| {
                let event = KeyEvent {
                    key: Key::Tab,
                    mods: rune::Mods {
                        ctrl: true,
                        shift,
                        ..Default::default()
                    },
                };
                assert!(
                    crate::ui::on_key(s, &event, tx),
                    "People ignored Ctrl+Tab with shift={shift}"
                );
                assert_eq!(s.people.tab, expected, "Ctrl+Tab with shift={shift}");
            });
        }

        rt.update(|s, _| s.open_hex());
        rt.frame(0.2);
        assert!(rt.find("settings-page-People").is_some());
        click(&mut rt, "settings-back");
        assert!(rt.find("people-roster").is_some());

        rt.update(|s, _| {
            s.go_meetings();
            s.open_finder();
            s.finder_query = TextEdit::new("people");
            s.finder_changed();
        });
        rt.frame(0.2);
        click(&mut rt, "finder-row-People");
        assert!(rt.find("people-roster").is_some());
        assert!(!rt.state.on_hex());

        rt.update(|s, _| {
            s.open_hex();
            s.hex.filter = TextEdit::new("External");
        });
        rt.frame(0.2);
        click(&mut rt, "find-setting-people-roster");
        assert_eq!(rt.state.people.tab, 1);
        assert!(rt.find("people-grouping").is_some());
        crate::ui::people::tap_menu_item(&mut rt, "people-companies");
        assert!(rt.state.companies.open);
        rt.update(|s, tx| {
            assert!(crate::ui::on_key(
                s,
                &KeyEvent {
                    key: Key::Escape,
                    mods: rune::Mods::default()
                },
                tx
            ));
        });
        rt.frame(0.2);
        assert!(!rt.state.companies.open);
        click(&mut rt, "people-grouping");
        assert!(rt.find("people-companies").is_some());
        assert!(!rt.state.on_hex());
    }

    #[test]
    fn people_search_results_open_people_page_instead_of_settings_rules() {
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.store.root = root.path().to_path_buf();
        s.config.features.people = true;
        for (query, expected_key, expected_tab) in [
            ("Our team", "people-roster", 0),
            ("External", "people-roster", 1),
            ("Teams", "settings-teams", 0),
            ("How people are added", "people-import", 0),
        ] {
            s.open_hex();
            s.hex.filter = TextEdit::new(query);
            let dest = results(&s)
                .into_iter()
                .find(|item| item.key == expected_key && item.tab == expected_tab)
                .unwrap_or_else(|| panic!("missing search result {expected_key} for {query}"));
            jump(&mut s, dest);
            assert!(!s.on_hex(), "{query} stayed in Settings");
            assert!(s.page() == crate::ui::nav::Page::People, "{query} page");
            assert_eq!(s.people.tab, expected_tab, "{query} tab");
            if expected_key == "settings-teams" {
                assert!(s.people.team_editor.is_some());
                s.people.team_editor = None;
            }
        }
    }

    fn stored_device_name(root: &std::path::Path) -> String {
        let file = std::fs::read(root.join("device.json")).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&file).unwrap();
        value["name"].as_str().unwrap().to_owned()
    }
    #[test]
    fn a_folder_device_shows_the_recording_date_not_a_receipt_date() {
        use chrono::TimeZone;
        let day = chrono::Local
            .with_ymd_and_hms(2026, 11, 1, 9, 30, 0)
            .unwrap();
        assert_eq!(
            folder_device_line(3, Some(day)),
            "3 meetings received. Latest meeting recorded 1 Nov 2026."
        );
        assert_eq!(folder_device_line(1, None), "1 meetings received.");
    }
    const BAD_NAME: &str = "Use 1 to 80 characters, with no control characters.";

    #[test]
    fn saving_the_device_name_stores_it_and_rejects_bad_input() {
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.store.root = root.path().to_path_buf();
        s.hex.shell.device_name = TextEdit::new("  Studio PC ");
        save_device_name(&mut s);
        assert_eq!(s.hex.shell.device_name_error, None);
        assert_eq!(stored_device_name(root.path()), "Studio PC");
        assert_eq!(s.hex.shell.device_name.text, "Studio PC");
        assert!(
            s.toast
                .as_ref()
                .is_some_and(|(t, _)| t.starts_with("Name saved."))
        );
        for bad in ["   ".to_owned(), "x".repeat(81), "tab\there".to_owned()] {
            s.hex.shell.device_name = TextEdit::new(&bad);
            save_device_name(&mut s);
            assert_eq!(s.hex.shell.device_name_error.as_deref(), Some(BAD_NAME));
            assert_eq!(stored_device_name(root.path()), "Studio PC");
        }
        s.hex.shell.device_name = TextEdit::new("Travel laptop");
        save_device_name(&mut s);
        assert_eq!(
            s.hex.shell.device_name_error, None,
            "a good name clears the error"
        );
        assert_eq!(stored_device_name(root.path()), "Travel laptop");
    }

    #[cfg(windows)]
    #[test]
    #[cfg(feature = "dev")]
    fn saving_the_device_name_is_blocked_while_pairing_is_busy() {
        let root = tempfile::tempdir().unwrap();
        let mut s = State::new();
        s.store.root = root.path().to_path_buf();
        s.hex.shell.device_name = TextEdit::new("Studio PC");
        save_device_name(&mut s);
        assert_eq!(stored_device_name(root.path()), "Studio PC");
        sidenote::core::relay_preview::Settings {
            enabled: true,
            address: "ws://127.0.0.1:9".into(),
            ..Default::default()
        }
        .save(root.path())
        .unwrap();
        s.relay_pair(false);
        assert!(s.relay_ui.pairing_busy(), "a real pairing job is running");
        s.hex.shell.device_name = TextEdit::new("Travel laptop");
        save_device_name(&mut s);
        assert_eq!(
            s.hex.shell.device_name_error.as_deref(),
            Some("Finish or cancel pairing before renaming this device.")
        );
        assert_eq!(stored_device_name(root.path()), "Studio PC");
        s.relay_cancel();
        save_device_name(&mut s);
        assert_eq!(s.hex.shell.device_name_error, None);
        assert_eq!(stored_device_name(root.path()), "Travel laptop");
        sidenote::core::relay_preview::disconnect(root.path()).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[cfg(feature = "dev")]
    fn linux_relay_settings_refuse_enable_and_allow_local_device_rename() {
        use sidenote::core::relay_preview::Settings;

        fn view(s: &State, _: &mut rune::Cx<State>) -> El {
            let p = crate::ui::theme::palette(false);
            relay_labs(s, &crate::ui::theme::kit(&p), p)
        }

        let root = tempfile::tempdir().unwrap();
        Settings {
            address: "ws://127.0.0.1:9".into(),
            ..Default::default()
        }
        .save(root.path())
        .unwrap();
        let settings = root.path().join("local/relay/settings.json");
        let original = std::fs::read(&settings).unwrap();
        let mut state = State::new();
        state.store.root = root.path().to_path_buf();
        state.relay_refresh();
        state.hex.shell.device_name = TextEdit::new("Studio PC");
        save_device_name(&mut state);
        assert_eq!(stored_device_name(root.path()), "Studio PC");

        let mut runtime = rune::Runtime::new(state, view, (600.0, 300.0), rune::Env::default());
        runtime.frame(0.0);
        let [left, top, width, height] = runtime
            .elements()
            .into_iter()
            .find(|el| el.key.as_deref() == Some("relay-preview-toggle"))
            .unwrap()
            .rect;
        let (x, y) = (left + width / 2.0, top + height / 2.0);
        runtime.pointer_move(x, y);
        runtime.pointer_down(x, y);
        runtime.pointer_up(x, y);
        runtime.frame(1.0 / 60.0);

        let state = &mut runtime.state;
        assert_eq!(
            state.hex.shell.relay_error.as_deref(),
            Some("Could not save relay preview settings.")
        );
        assert_eq!(state.feature_error, None);
        assert!(!state.hex.shell.relay.enabled);
        assert_eq!(
            state.hex.shell.relay.unavailable_reason.as_deref(),
            Some(sidenote_sync::RELAY_UNAVAILABLE)
        );
        assert!(!state.relay_ui.pairing_busy());
        assert_eq!(std::fs::read(&settings).unwrap(), original);
        assert_eq!(stored_device_name(root.path()), "Studio PC");

        state.hex.shell.device_name = TextEdit::new("Travel laptop");
        save_device_name(state);
        assert_eq!(state.hex.shell.device_name_error, None);
        assert_eq!(stored_device_name(root.path()), "Travel laptop");
        assert_eq!(std::fs::read(settings).unwrap(), original);
    }

    #[test]
    fn merged_kb_validation_reason_reaches_the_inline_error_without_raw_io_details() {
        crate::test_paths::isolate();
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("config.json");
        std::fs::write(&path, r#"{"version":1,"features":{},"notes":{}}"#).unwrap();
        let mut draft = sidenote::core::Config::load_in(root.path()).unwrap();
        draft.knowledge_base.company_name = "Synthetic company".into();
        let error = draft.save(root.path()).unwrap_err();
        let message = kb_save_error(&error);
        assert!(message.contains("merging other saved changes"));
        assert!(message.contains("Enter the repository folder."));
        assert!(message.contains("Reload Settings"));
        assert!(!message.contains("Synthetic company"));
        assert_eq!(
            kb_save_error(&std::io::Error::other("Synthetic private path")),
            "Could not save knowledge base. Reload Settings and try again."
        );
    }

    #[test]
    fn kb_edit_preserves_untouched_values_and_meaningful_path_whitespace() {
        let mut base = sidenote::core::config::KnowledgeBase::default();
        base.repo_path = " E:/example/kb ".into();
        base.revision = "origin/main".into();
        base.source_roots = vec![" handbook".into(), "docs ".into()];
        base.company_name = " Example company ".into();
        base.people_roster_source = " people/roster.md".into();
        let mut fields = [
            TextEdit::new(&base.repo_path),
            TextEdit::new(&base.revision),
            TextEdit::new(base.source_roots.join("\n")),
            TextEdit::new(&base.company_name),
            TextEdit::new(&base.people_roster_source),
        ];
        assert_eq!(
            serde_json::to_value(kb_edits(&base, &fields)).unwrap(),
            serde_json::to_value(&base).unwrap()
        );
        fields[3] = TextEdit::new("Example revision");
        let edited = kb_edits(&base, &fields);
        assert_eq!(edited.repo_path, base.repo_path);
        assert_eq!(edited.revision, base.revision);
        assert_eq!(edited.source_roots, base.source_roots);
        assert_eq!(edited.people_roster_source, base.people_roster_source);
        assert_eq!(edited.company_name, "Example revision");
        fields[2] = TextEdit::new(" handbook\ndocs \n another folder ");
        assert_eq!(
            kb_edits(&base, &fields).source_roots,
            [" handbook", "docs ", " another folder "]
        );
    }

    #[test]
    fn roster_diagnostic_shows_quietly_in_settings() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.memory = true;
        state.config.knowledge_base.people_roster_source = "people/roster.md".into();
        state.people.affiliations.notice =
            Some("Could not read the configured Markdown team roster.".into());
        state.hex_open = true;
        navigate(&mut state, Page::Meetings, 1);
        state.hex.shell.kb_open = true;
        load_kb(&mut state);
        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            (1280.0, 900.0),
            rune::Env::default(),
        );
        rt.frame(0.0);
        assert!(rt.find("kb-roster-notice").is_some());
        assert!(
            rt.elements().iter().any(|e| e.text.as_deref()
                == Some("Could not read the configured Markdown team roster."))
        );
        assert!(
            rt.elements()
                .iter()
                .filter(|e| e.key.as_deref() == Some("kb-roster-notice"))
                .all(|e| e.role != "alert")
        );
    }

    #[test]
    fn roster_diagnostic_reaches_settings_while_people_is_off() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.memory = true;
        state.config.features.people = false;
        state.config.knowledge_base.repo_path = "/unreachable/synthetic".into();
        state.config.knowledge_base.revision = "origin/main".into();
        state.config.knowledge_base.people_roster_source = "people/roster.md".into();
        let options = state.refresh_options();
        assert!(!options.people);
        assert!(options.memory);
        assert!(
            options.read_affiliations().is_some(),
            "a refresh with Memory on and People off reads the roster"
        );
        let off = crate::ui::refresh::Options {
            memory: false,
            ..options
        };
        assert!(off.read_affiliations().is_none());
        state.people.affiliations = sidenote::core::people::Affiliations::load(&state.config);
        assert!(state.people.affiliations.notice.is_some());
        state.hex_open = true;
        navigate(&mut state, Page::Meetings, 1);
        state.hex.shell.kb_open = true;
        load_kb(&mut state);
        let mut rt = rune::Runtime::new(
            state,
            crate::ui::view,
            (1280.0, 900.0),
            rune::Env::default(),
        );
        rt.frame(0.0);
        assert!(rt.find("kb-roster-notice").is_some());
        assert!(rt.elements().iter().any(|e| {
            e.key.as_deref() == Some("kb-roster-notice")
                && e.text
                    .as_deref()
                    .is_some_and(|t| t.contains("Could not read"))
        }));
    }

    #[test]
    fn meetings_tab_row_stays_compact_and_summary_settings_stay_on_summaries() {
        assert_eq!(Page::Meetings.tabs(), ["Summaries", "Daily check"]);
        assert_eq!(
            Page::Hex.tabs(),
            ["Engine", "Microphone", "Call apps", "Meeting recording"]
        );
        assert_eq!(current(Page::Hex.section(0)), (Page::Hex, 0));
        assert_eq!(current(Page::Hex.section(1)), (Page::Hex, 1));
        assert_eq!(current(Page::Hex.section(2)), (Page::Hex, 2));
        assert_eq!(current(Page::Hex.section(3)), (Page::Hex, 3));
        let fixture: Vec<Setting> = serde_json::from_str(include_str!(
            "../../../tools/ui-fixtures/settings-recording.json"
        ))
        .unwrap();
        for st in fixture.iter().filter(|st| {
            matches!(
                st.key.as_str(),
                "meetings.summaries" | "meetings.opencode_model"
            )
        }) {
            assert_eq!(location(st), (Page::Meetings, 0, false));
        }
    }
    #[test]
    fn approved_search_map_keeps_live_destinations_and_retires_hex_engine_rows() {
        let map: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tools/ui-fixtures/settings-search-map.json"
        ))
        .unwrap();
        let rows = map.as_array().unwrap();
        assert_eq!(rows.len(), 49);
        let fixture: Fixture =
            serde_json::from_str(include_str!("../../../tools/ui-fixtures/hex.json")).unwrap();
        let mut state = State::new();
        state.hex.settings = fixture.settings;
        for feature in AppFeature::EXPERIMENTAL {
            if !state.config.features.enabled(feature) {
                state.config.features.toggle(feature);
            }
        }
        let entries = index_for_channel(&state, Channel::Dev);
        let mut retired = 0;
        for row in rows {
            let key = row["key"].as_str().unwrap();
            let alias = legacy_aliases()
                .iter()
                .find(|a| a.words.split_whitespace().any(|w| w == key))
                .unwrap_or_else(|| panic!("Missing alias {key}"));
            let retired_hex_engine = matches!(
                key,
                "dictation.shortcut"
                    | "dictation.language"
                    | "dictation.max_seconds"
                    | "dictation.paste_method"
                    | "dictation.remove_filler_words"
                    | "shortcuts.paste_last"
                    | "shortcuts.toggle_meeting"
                    | "cloud.api_key"
                    | "network.proxy"
                    | "hex.model"
            );
            if retired_hex_engine {
                retired += 1;
                assert!(
                    entries
                        .iter()
                        .all(|destination| destination.key != alias.target),
                    "Retired destination for {key} is still searchable"
                );
                continue;
            }
            let dest = entries
                .iter()
                .find(|d| d.key == alias.target)
                .unwrap_or_else(|| panic!("Missing destination {key}"));
            assert!(
                row["home"].as_str().unwrap().starts_with(dest.page.name()),
                "Wrong page for {key}"
            );
            assert!(
                dest.tab < dest.page.tabs().len().max(1),
                "Invalid tab for {key}"
            );
        }
        assert_eq!(retired, 10);
    }
    #[test]
    fn recording_settings_toggle_pill_capture_visibility() {
        let _scoped = crate::test_paths::scoped();
        let mut s = State::new();
        s.open_hex();
        navigate(&mut s, Page::Hex, 3);
        let mut rt = settings_runtime(s, (1280.0, 900.0));
        assert!(rt.find("meeting-icon-visibility-toggle").is_none());
        let listed: Vec<_> = index(&rt.state)
            .into_iter()
            .filter(|entry| entry.key.starts_with("meeting-icon-"))
            .map(|entry| entry.key)
            .collect();
        assert_eq!(listed, ["meeting-icon-capture-row"]);
        assert!(rt.state.config.meeting_icon_in_captures);
        for visible in [false, true] {
            tap_key(&mut rt, "meeting-icon-capture-toggle");
            assert_eq!(rt.state.config.meeting_icon_in_captures, visible);
            let saved = sidenote::core::Config::load_in(&rt.state.store.root).unwrap();
            assert_eq!(saved.meeting_icon_in_captures, visible);
            assert_eq!(rt.state.feature_error, None);
            rt.settle_all();
        }
        rt.update(|s, _| navigate(s, Page::General, 0));
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("meeting-icon-visibility-toggle").is_none());
    }

    #[test]
    fn pill_capture_switch_stays_put_when_the_save_fails() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("config.json")).unwrap();
        let mut rt = live_transcript_runtime(root.path(), (1334.0, 900.0));
        assert!(rt.state.config.meeting_icon_in_captures);
        tap_key(&mut rt, "meeting-icon-capture-toggle");
        assert!(rt.state.config.meeting_icon_in_captures);
        let failed = "Could not save recorder settings. Try again.";
        let elements = rt.elements();
        assert!(elements.iter().any(|e| e.text.as_deref() == Some(failed)));
    }

    #[test]
    fn settings_navigation_resolves_to_solar_at_every_weight() {
        let expected = [
            (Page::General, "solar-user"),
            (Page::Meetings, "solar-document"),
            (Page::Prompts, "solar-notebook-minimalistic"),
            (Page::Experimental, "solar-flask"),
            (Page::Tasks, "solar-check-circle"),
            (Page::Helpers, "solar-four-point-star"),
            (Page::ConnectedApps, "solar-link"),
            (Page::Hex, "solar-microphone-3"),
            (Page::Appearance, "solar-sun"),
            (Page::Sync, "solar-monitor-smartphone"),
            (Page::Privacy, "solar-lock-keyhole-minimalistic"),
            (Page::Updates, "solar-download-minimalistic"),
            (Page::Diagnostics, "solar-pulse"),
        ];
        for (page, glyph) in expected {
            icons::assert_solar_weights(page.icon(), glyph);
        }
        icons::assert_solar_weights(Page::People.icon(), "solar-users-group-rounded");
        let mic = row_icon("meetings.record_my_microphone");
        icons::assert_solar_weights(mic, "solar-microphone-3");
    }

    #[test]
    fn settings_pages_follow_benchmark_before_app_only_pages() {
        assert_eq!(
            Page::ALL,
            [
                Page::General,
                Page::Meetings,
                Page::People,
                Page::Prompts,
                Page::Tasks,
                Page::Helpers,
                Page::ConnectedApps,
                Page::Hex,
                Page::Sync,
                Page::Appearance,
                Page::Privacy,
                Page::Updates,
                Page::Diagnostics,
                Page::Experimental,
            ]
        );
    }

    #[test]
    fn groups_headings_follow_spec_order() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.open_hex();
        let mut rt = rune::Runtime::with_text(
            state,
            crate::ui::view,
            (1334.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(
                crate::ui::theme::fonts(),
                (crate::ui::theme::SANS, "Inter Variable"),
            ),
        );
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let mut ordered: Vec<(&str, f32)> = elements
            .iter()
            .filter_map(|element| {
                let key = element.key.as_deref()?;
                if key.starts_with("settings-heading-") || key.starts_with("settings-page-") {
                    Some((key, element.rect[1]))
                } else {
                    None
                }
            })
            .collect();
        ordered.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
        let actual: Vec<&str> = ordered.iter().map(|(key, _)| *key).collect();
        // Spec section 2 order.
        let groups: [(&str, &[Page]); 5] = [
            (
                "settings-heading-you-and-meetings",
                &[Page::General, Page::Meetings, Page::People, Page::Prompts],
            ),
            ("settings-heading-your-work", &[Page::Tasks]),
            (
                "settings-heading-ask-and-agents",
                &[Page::Helpers, Page::ConnectedApps],
            ),
            (
                "settings-heading-this-pc",
                &[Page::Hex, Page::Sync, Page::Appearance],
            ),
            (
                "settings-heading-data-and-maintenance",
                &[
                    Page::Privacy,
                    Page::Updates,
                    Page::Diagnostics,
                    Page::Experimental,
                ],
            ),
        ];
        let mut expected: Vec<String> = Vec::new();
        for (heading, pages) in groups {
            let visible: Vec<Page> = pages
                .iter()
                .copied()
                .filter(|page| page.visible(CHANNEL) && page.shown(&rt.state))
                .collect();
            if visible.is_empty() {
                continue;
            }
            expected.push(heading.to_owned());
            for page in visible {
                expected.push(format!("settings-page-{}", page.name()));
            }
        }
        assert_eq!(actual, expected);
        for (heading, label) in [
            ("settings-heading-you-and-meetings", "You and meetings"),
            ("settings-heading-ask-and-agents", "Ask and agents"),
            ("settings-heading-this-pc", "This PC"),
            (
                "settings-heading-data-and-maintenance",
                "Data and maintenance",
            ),
        ] {
            if expected.iter().any(|key| key == heading) {
                // The keyed row holds the label as a child text element.
                let row = elements
                    .iter()
                    .find(|element| element.key.as_deref() == Some(heading))
                    .unwrap_or_else(|| panic!("missing {heading}"));
                let inside = format!("{}/", row.path);
                assert!(
                    elements
                        .iter()
                        .any(|element| element.path.starts_with(&inside)
                            && element.text.as_deref() == Some(label)),
                    "{heading} shows {label:?}"
                );
            }
        }
    }

    #[test]
    fn groups_headings_fit_in_the_drawer_at_phone_width() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.open_hex();
        let mut rt = rune::Runtime::with_text(
            state,
            crate::ui::view,
            (390.0, 844.0),
            rune::Env::default(),
            rune::text::TextSystem::new(
                crate::ui::theme::fonts(),
                (crate::ui::theme::SANS, "Inter Variable"),
            ),
        );
        rt.settle_all();
        rt.frame(0.0);
        let (x, y) = rt
            .find("sidebar-toggle")
            .unwrap_or_else(|| panic!("missing sidebar-toggle"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.2);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let rect = |key: &str| {
            elements
                .iter()
                .find(|element| element.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
                .rect
        };
        let drawer = rect("settings-drawer");
        assert!(drawer[3] > 0.0);
        let headings: Vec<[f32; 4]> = elements
            .iter()
            .filter(|element| {
                element
                    .key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("settings-heading-"))
            })
            .map(|element| element.rect)
            .collect();
        assert!(!headings.is_empty());
        let rows: Vec<[f32; 4]> = elements
            .iter()
            .filter(|element| {
                element
                    .key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("settings-page-"))
            })
            .map(|element| element.rect)
            .collect();
        assert!(!rows.is_empty());
        for heading in &headings {
            assert!(
                heading[0] >= drawer[0] - 1.0
                    && heading[1] >= drawer[1] - 1.0
                    && heading[0] + heading[2] <= drawer[0] + drawer[2] + 1.0
                    && heading[1] + heading[3] <= drawer[1] + drawer[3] + 1.0,
                "heading {heading:?} outside drawer {drawer:?}"
            );
            for row in &rows {
                let overlap = heading[0] < row[0] + row[2]
                    && row[0] < heading[0] + heading[2]
                    && heading[1] < row[1] + row[3]
                    && row[1] < heading[1] + heading[3];
                assert!(!overlap, "heading {heading:?} overlaps row {row:?}");
            }
        }
    }

    #[test]
    fn groups_no_heading_without_a_visible_page() {
        // Runs in both the Stable and Dev test builds, so each channel's page set is checked.
        crate::test_paths::isolate();
        let mut state = State::new();
        state.open_hex();
        let mut rt = rune::Runtime::with_text(
            state,
            crate::ui::view,
            (1334.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(
                crate::ui::theme::fonts(),
                (crate::ui::theme::SANS, "Inter Variable"),
            ),
        );
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let headings: Vec<&str> = elements
            .iter()
            .filter_map(|element| element.key.as_deref())
            .filter(|key| key.starts_with("settings-heading-"))
            .collect();
        let distinct: HashSet<&str> = Page::ALL
            .into_iter()
            .filter(|page| page.visible(CHANNEL))
            .map(|page| page.group())
            .collect();
        assert_eq!(headings.len(), distinct.len());
        for heading in &headings {
            let slug = heading
                .strip_prefix("settings-heading-")
                .unwrap_or_else(|| panic!("bad heading key {heading}"));
            assert!(
                Page::ALL
                    .into_iter()
                    .filter(|page| page.visible(CHANNEL))
                    .any(|page| page.group().to_ascii_lowercase().replace(' ', "-") == *slug),
                "{heading} has no visible page"
            );
        }
    }

    #[test]
    fn group_heading_spacing_and_sidebar_colour() {
        fn list<const DARK: bool>(s: &State, _: &mut rune::Cx<State>) -> El {
            let p = crate::ui::theme::sidebar_palette(DARK, crate::ui::theme::palette(DARK));
            settings_list(
                s,
                &crate::ui::theme::kit(&p),
                p,
                nav::open_width(s),
                s.app_w.get() >= DRAWER_AT,
            )
            .h_full()
        }

        for width in [1320.0, 360.0] {
            for dark in [false, true] {
                let state = work_tasks_state(None);
                state.app_w.set(width);
                let mut rt = rune::Runtime::new(
                    state,
                    if dark { list::<true> } else { list::<false> },
                    (width, 900.0),
                    rune::Env::default(),
                );
                rt.frame(0.0);
                let elements: Vec<_> = rt.elements().into_iter().filter(|e| !e.exiting).collect();
                let heading = element_rect(&elements, "settings-heading-your-work");
                let page = element_rect(&elements, "settings-page-Tasks");
                let next = element_rect(&elements, "settings-heading-ask-and-agents");
                assert_eq!(heading[3], 20.0);
                assert_eq!(page[1] - heading[1], 22.0);
                assert_eq!(page[3], 32.0);
                assert_eq!(next[1] - page[1] - page[3], 12.0);
                let label = elements
                    .iter()
                    .find(|e| e.text.as_deref() == Some("Your work"))
                    .unwrap();
                assert_eq!(label.rect[0] - heading[0], 10.0);
                let p = crate::ui::theme::sidebar_palette(dark, crate::ui::theme::palette(dark));
                assert_eq!(label.text_color, Some(p.soft));

                rt.update(|s, _| s.hex.filter = TextEdit::new("sound"));
                rt.frame(0.0);
                assert!(rt.elements().iter().filter(|e| !e.exiting).all(|e| {
                    !e.key
                        .as_deref()
                        .is_some_and(|key| key.starts_with("settings-heading-"))
                }));
            }
        }
    }

    #[test]
    fn groups_search_hides_headings() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.open_hex();
        state.hex.filter = TextEdit::new("sound");
        let mut rt = rune::Runtime::with_text(
            state,
            crate::ui::view,
            (1334.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(
                crate::ui::theme::fonts(),
                (crate::ui::theme::SANS, "Inter Variable"),
            ),
        );
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .filter_map(|element| element.key.as_deref())
                .all(|key| !key.starts_with("settings-heading-")
                    && !key.starts_with("settings-page-")),
            "search results replaced the grouped list"
        );
        assert!(
            elements.iter().any(|element| element
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with("find-setting-"))),
            "expected search results for \"sound\""
        );
    }

    pub fn settings_runtime(state: State, size: (f32, f32)) -> rune::Runtime<State> {
        let mut rt = rune::Runtime::with_text(
            state,
            crate::ui::view,
            size,
            rune::Env::default(),
            rune::text::TextSystem::new(
                crate::ui::theme::fonts(),
                (crate::ui::theme::SANS, "Inter Variable"),
            ),
        );
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    #[test]
    fn the_recorder_notice_opens_the_engine_tab_and_offers_no_action_there() {
        crate::test_paths::isolate();
        let mut s = State::new();
        super::super::notes_stop_tests::set_listener_ready(&mut s, true);
        s.open_hex();
        navigate(&mut s, Page::Hex, 3);
        s.hex.settings_status_pending = false;
        let recorder = super::super::recorder_state(&s);
        let mut rt = settings_runtime(s, (1320.0, 900.0));
        let shown = rt.find("meetings-recorder-notice").is_some();
        assert_eq!(shown, recorder != super::super::RecorderState::Ready);
        let action = rt.find("meetings-recorder-notice-action").is_some();
        assert_eq!(action, recorder.action_label().is_some());
        if action {
            tap_key(&mut rt, "meetings-recorder-notice-action");
            rt.update(|s, _| s.hex.settings_status_pending = false);
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(active(&rt.state), (Page::Hex, 0));
            assert!(rt.find("meetings-recorder-notice").is_some());
            assert!(rt.find("meetings-recorder-notice-action").is_none());
            assert!(rt.find("recorder-native-note").is_some());
        }
    }

    fn work_tasks_state(root: Option<&std::path::Path>) -> State {
        crate::test_paths::isolate();
        let mut state = State::new();
        if let Some(root) = root {
            state.store.root = root.to_path_buf();
            state.tasks.store = sidenote::core::TaskStore::new(root.to_path_buf());
            state.tasks.layout = TasksLayout::List;
        }
        state.config.features.tasks = true;
        state.open_hex();
        navigate(&mut state, Page::Tasks, 0);
        state
    }

    fn tap_key(rt: &mut rune::Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.2);
    }

    #[test]
    fn appearance_offers_local_theme_mode() {
        if run_appearance_test("appearance_offers_local_theme_mode") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        for width in [1280.0, 1050.0] {
            let mut rt = appearance_runtime(root.path(), (width, 800.0));
            rt.set_system_dark(false);
            assert!(rt.find("sidenote-theme-options").is_some());
            assert_appearance(&mut rt, false, 2, true);
        }
        let mut rt = appearance_runtime(root.path(), (1280.0, 800.0));
        rt.set_system_dark(true);
        tap_appearance(&mut rt, "theme-mode-light");
        assert_appearance(&mut rt, false, 0, true);
        isolated_process::acknowledge_pass();
    }

    fn run_appearance_test(name: &str) -> bool {
        let name = format!("ui::hex::settings::tests::{name}");
        isolated_process::run("SIDENOTE_APPEARANCE_TEST", &name, |_| {})
    }

    fn appearance_state(root: &std::path::Path) -> State {
        let store = sidenote::core::StateStore::new(root.to_path_buf());
        let mut state = State::new_in(Some(store), false);
        state.hex_open = true;
        state.hex.section = Section::Identity;
        state
    }

    #[test]
    fn settings_nav_collapse_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        for hidden in [true, false] {
            let mut state = appearance_state(dir.path());
            state.app_w.set(DRAWER_AT);
            assert_eq!(state.hex.shell.nav_hidden, !hidden);
            toggle_nav(&mut state);
            assert_eq!(appearance_state(dir.path()).hex.shell.nav_hidden, hidden);
        }
    }

    fn appearance_runtime(root: &std::path::Path, size: (f32, f32)) -> rune::Runtime<State> {
        let nav_size = (size.0, size.1.max(800.0));
        let mut rt = settings_runtime(appearance_state(root), nav_size);
        if size.0 < DRAWER_AT {
            tap_appearance(&mut rt, "sidebar-toggle");
        }
        tap_appearance(&mut rt, "settings-page-Appearance and startup");
        assert_eq!(active(&rt.state), (Page::Appearance, 0));
        if size != nav_size {
            rt.set_viewport(size, 1.0);
            settle_appearance(&mut rt);
        }
        rt
    }

    fn settle_appearance(rt: &mut rune::Runtime<State>) {
        rt.frame(0.2);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn tap_appearance(rt: &mut rune::Runtime<State>, key: &str) {
        tap_key(rt, key);
        settle_appearance(rt);
    }

    fn assert_appearance(rt: &mut rune::Runtime<State>, dark: bool, selected: usize, docked: bool) {
        settle_appearance(rt);
        let palette = crate::ui::theme::palette(dark);
        let elements = rt.elements();
        let element = |key: &str| {
            elements
                .iter()
                .find(|item| item.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
        };
        assert_eq!(element("app").fill, palette.bg);
        assert_eq!(element("settings-title").text_color, Some(palette.ink));
        if docked {
            let sidebar = crate::ui::theme::sidebar_palette(dark, palette);
            assert_eq!(element("settings-sidebar").fill, sidebar.side);
        }
        let mode = element("sidenote-theme-options");
        assert_eq!(mode.role, "radiogroup");
        assert_eq!(mode.label.as_deref(), Some("Sidenote theme mode"));
        assert_eq!(mode.fill.a, 0.0);
        assert_eq!(
            elements
                .iter()
                .filter(|item| item.role == "radio" && item.path.starts_with(mode.path.as_str()))
                .count(),
            3
        );
        assert!(
            elements
                .iter()
                .any(|item| item.text.as_deref() == Page::Appearance.subtitle()),
            "expected the Appearance subtitle"
        );
        assert!(
            elements
                .iter()
                .all(|item| item.text.as_deref() != Some("Applies to this PC")),
            "Appearance page should not say Applies to this PC"
        );
        for (index, key, label, halves) in [
            (0, "theme-mode-light", "Light", &[false][..]),
            (1, "theme-mode-dark", "Dark", &[true][..]),
            (
                2,
                "theme-mode-system",
                appearance::SYSTEM_MODE_LABEL,
                &[false, true][..],
            ),
        ] {
            let radio = element(key);
            assert_eq!(radio.role, "radio");
            assert_eq!(radio.label.as_deref(), Some(label));
            assert!(radio.focusable);
            assert_eq!(radio.item_selected, index == selected);
            assert_eq!(radio.rect, radio.visible, "{label} should be fully visible");
            let preview_key = format!("{key}-preview");
            let preview = element(preview_key.as_str());
            assert_eq!(preview.rect, preview.visible);
            assert_eq!(preview.rect[3], 84.0);
            assert_eq!(preview.radius, 10.0);
            for (half, half_dark) in halves.iter().enumerate() {
                let shown = element(&format!("{key}-preview-{half}"));
                assert_eq!(shown.fill, crate::ui::theme::palette(*half_dark).bg);
                assert!(
                    (shown.rect[2] * halves.len() as f32 - preview.rect[2]).abs() <= 3.0,
                    "{label} half {half}: {:?} in {:?}",
                    shown.rect,
                    preview.rect
                );
            }
            let marks = ["check", "selection"].map(|part| format!("{key}-{part}"));
            for mark in &marks {
                let mark = elements
                    .iter()
                    .find(|item| !item.exiting && item.key.as_deref() == Some(mark.as_str()));
                assert_eq!(mark.is_some(), index == selected, "{label} selection marks");
                if let Some(mark) = mark {
                    assert_eq!(mark.rect, mark.visible, "{label} selection mark is cut off");
                }
            }
            if index == selected {
                let ring = element(&marks[1]).rect;
                let [x, y, w, h] = preview.rect;
                for (got, want) in ring.into_iter().zip([x - 4.0, y - 4.0, w + 8.0, h + 8.0]) {
                    assert!((got - want).abs() <= 1.0, "{label} ring {ring:?}");
                }
            }
        }
        let [column_x, _, column_w, _] = element("sidenote-theme-mode").rect;
        let tiles = ["theme-mode-light", "theme-mode-dark", "theme-mode-system"]
            .map(|key| element(&format!("{key}-preview")).rect);
        let left_gap = tiles[0][0] - column_x;
        let right_gap = column_x + column_w - (tiles[2][0] + tiles[2][2]);
        if docked {
            assert_eq!(column_w, PAGE_COLUMN);
        }
        assert!((left_gap - right_gap).abs() <= 1.0, "column {column_w}");
        for pair in tiles.windows(2) {
            assert!((pair[0][2] - pair[1][2]).abs() <= 1.0);
            assert!((pair[1][0] - pair[0][0] - pair[0][2] - 12.0).abs() <= 1.0);
        }
    }

    fn assert_theme_focus(rt: &rune::Runtime<State>, key: &str) {
        assert!(
            rt.elements()
                .iter()
                .any(|item| item.focused && (item.key.as_deref() == Some(key) || item.path == key)),
            "{key} should keep focus"
        );
    }

    fn assert_theme_tab_order(rt: &mut rune::Runtime<State>, selected: &str) {
        let elements = rt.elements();
        let group = elements
            .iter()
            .position(|e| e.key.as_deref() == Some("sidenote-theme-options"))
            .unwrap();
        let stop = |e: &&rune::ElementInfo| e.focusable;
        let before = elements[..group]
            .iter()
            .rev()
            .filter(|e| e.role != "tab" || e.item_selected)
            .find(stop)
            .unwrap();
        let after = &elements[group + 1..]
            .iter()
            .filter(|e| !e.path.starts_with(elements[group].path.as_str()))
            .chain(&elements[..group])
            .find(stop)
            .unwrap()
            .path;
        rt.update(|_, tx| tx.focus(before.key.as_deref().unwrap(), true));
        settle_appearance(rt);
        assert_theme_focus(rt, &before.path);
        for (shift, expected) in [
            (false, selected),
            (false, after),
            (true, selected),
            (true, &before.path),
        ] {
            rt.key(rune::KeyEvent {
                key: rune::Key::Tab,
                mods: rune::Mods {
                    shift,
                    ..Default::default()
                },
            });
            settle_appearance(rt);
            assert_theme_focus(rt, expected);
        }
    }

    #[test]
    fn appearance_switches_immediately_and_reopens_each_saved_mode() {
        use rune::Key;

        if run_appearance_test("appearance_switches_immediately_and_reopens_each_saved_mode") {
            return;
        }
        for (size, os_dark) in [((1280.0, 800.0), true), ((390.0, 844.0), false)] {
            let docked = size.0 > DRAWER_AT;
            let root = tempfile::tempdir().unwrap();
            std::fs::create_dir(root.path().join("local")).unwrap();
            std::fs::write(root.path().join("local/ui.json"), "{}").unwrap();
            let mut rt = appearance_runtime(root.path(), size);
            rt.set_system_dark(os_dark);
            rt.frame(0.2);
            assert_appearance(&mut rt, os_dark, 2, docked);
            for (index, key, mode, dark) in [
                (0, "theme-mode-light", ThemeMode::Light, false),
                (1, "theme-mode-dark", ThemeMode::Dark, true),
                (2, "theme-mode-system", ThemeMode::System, os_dark),
            ] {
                tap_appearance(&mut rt, key);
                assert_eq!(rt.state.theme_mode, mode);
                assert_appearance(&mut rt, dark, index, docked);
                assert_theme_focus(&rt, key);
                rt = appearance_runtime(root.path(), size);
                rt.set_system_dark(!os_dark);
                rt.frame(0.2);
                assert_appearance(
                    &mut rt,
                    if index == 2 { !os_dark } else { dark },
                    index,
                    docked,
                );
                rt.set_system_dark(os_dark);
                rt.frame(0.2);
                assert_appearance(&mut rt, dark, index, docked);
            }
            assert!(!rt.state.hex.running());
            assert!(!rt.state.hex.settings_status_pending);

            assert_theme_tab_order(&mut rt, "theme-mode-system");
            tap_appearance(&mut rt, "theme-mode-system");
            rt.key(Key::Left.into());
            assert_appearance(&mut rt, true, 1, docked);
            assert_theme_focus(&rt, "theme-mode-dark");
            assert!(rt.elements().iter().any(|e| e.focused && e.focus_visible));
            assert_eq!(UiPrefs::load(root.path()).theme_mode, ThemeMode::Dark);

            tap_appearance(&mut rt, "theme-mode-light");
            rt.update(|_, tx| tx.focus("theme-mode-dark", true));
            assert_appearance(&mut rt, false, 0, docked);
            assert_theme_focus(&rt, "theme-mode-dark");
            rt.key(Key::Enter.into());
            assert_appearance(&mut rt, true, 1, docked);
            assert_theme_focus(&rt, "theme-mode-dark");
            assert_eq!(UiPrefs::load(root.path()).theme_mode, ThemeMode::Dark);
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn theme_marks_fit_cells_without_moving_labels() {
        if run_appearance_test("theme_marks_fit_cells_without_moving_labels") {
            return;
        }
        let mut text = rune::text::TextSystem::new(
            crate::ui::theme::fonts(),
            (crate::ui::theme::SANS, "Inter Variable"),
        );
        for width in [360.0, 390.0, 1320.0] {
            for dark in [false, true] {
                let _paths = crate::test_paths::scoped();
                let root = tempfile::tempdir().unwrap();
                let mut rt = appearance_runtime(root.path(), (width, 2400.0));
                rt.set_system_dark(dark);
                settle_appearance(&mut rt);
                for (key, other) in [
                    (
                        "theme-mode-system",
                        if dark {
                            "theme-mode-dark"
                        } else {
                            "theme-mode-light"
                        },
                    ),
                    ("theme-light-olive", "theme-light-sage"),
                    ("theme-dark-olive-charcoal", "theme-dark-lime"),
                ] {
                    tap_appearance(&mut rt, key);
                    let elements: Vec<_> =
                        rt.elements().into_iter().filter(|e| !e.exiting).collect();
                    let [x, y, w, h] = element_rect(&elements, &format!("{key}-cell"));
                    let mut label = |items: &[rune::ElementInfo]| {
                        let radio = items
                            .iter()
                            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                            .unwrap();
                        let item = items
                            .iter()
                            .find(|e| {
                                !e.exiting
                                    && e.key.as_deref() == Some("label")
                                    && e.path.starts_with(&radio.path)
                            })
                            .unwrap();
                        assert_eq!(item.text, radio.label);
                        let expected = text
                            .measure(
                                item.text.as_deref().unwrap(),
                                roles::SMALL.medium().style(),
                                1.0,
                            )
                            .0;
                        assert!(
                            item.rect[2] + 0.5 >= expected,
                            "{key} at {width} dark={dark}"
                        );
                        assert_eq!(item.rect, item.visible);
                        item.rect
                    };
                    let before = label(&elements);
                    for [left, top, width, height] in [
                        before,
                        element_rect(&elements, &format!("{key}-selection")),
                        element_rect(&elements, &format!("{key}-check")),
                    ] {
                        assert!(
                            left >= x - 0.5
                                && top >= y - 0.5
                                && left + width <= x + w + 0.5
                                && top + height <= y + h + 0.5,
                            "{key} at {w} dark={dark}"
                        );
                    }
                    tap_appearance(&mut rt, other);
                    assert_eq!(
                        before,
                        label(&rt.elements()),
                        "{key} at {width} dark={dark}"
                    );
                }
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn appearance_shows_each_full_theme_label_at_desktop_and_minimum_width() {
        if run_appearance_test(
            "appearance_shows_each_full_theme_label_at_desktop_and_minimum_width",
        ) {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut text = rune::text::TextSystem::new(
            crate::ui::theme::fonts(),
            (crate::ui::theme::SANS, "Inter Variable"),
        );
        for size in [(1280.0, 800.0), (360.0, 480.0)] {
            let mut rt = appearance_runtime(root.path(), size);
            for dark in [false, true] {
                rt.set_system_dark(dark);
                assert_appearance(&mut rt, dark, 2, size.0 > DRAWER_AT);
                let elements = rt.elements();
                for label in ["Light", "Dark", appearance::SYSTEM_MODE_LABEL] {
                    let item = elements
                        .iter()
                        .find(|item| {
                            item.key.as_deref() == Some("label")
                                && item.text.as_deref() == Some(label)
                        })
                        .unwrap();
                    let expected = text.measure(label, roles::SMALL.medium().style(), 1.0).0;
                    assert!(
                        item.visible[2] + 0.5 >= expected,
                        "{label} clips at {size:?}, dark={dark}"
                    );
                }
                let app = elements
                    .iter()
                    .find(|item| item.key.as_deref() == Some("app"))
                    .unwrap()
                    .rect;
                for (group_key, labels) in [
                    (
                        "sidenote-light-theme-options",
                        ["Olive", "Olive soft", "Sage", "Lime", "Rose"],
                    ),
                    (
                        "sidenote-dark-theme-options",
                        ["Olive charcoal", "Olive layers", "Charcoal", "Lime", "Rose"],
                    ),
                ] {
                    let group = elements
                        .iter()
                        .find(|item| item.key.as_deref() == Some(group_key))
                        .unwrap();
                    let group_radios: Vec<_> = elements
                        .iter()
                        .filter(|item| {
                            item.role == "radio" && item.path.starts_with(group.path.as_str())
                        })
                        .collect();
                    assert_eq!(group_radios.len(), labels.len(), "{group_key} at {size:?}");
                    for (radio, label) in group_radios.into_iter().zip(labels) {
                        assert_eq!(radio.label.as_deref(), Some(label));
                        assert!(
                            radio.rect[0] >= app[0] - 0.5
                                && radio.rect[0] + radio.rect[2] <= app[0] + app[2] + 0.5,
                            "{group_key} {label} outside page at {size:?}: {:?} vs {:?}",
                            radio.rect,
                            app
                        );
                        let item = elements
                            .iter()
                            .find(|item| {
                                item.key.as_deref() == Some("label")
                                    && item.path.starts_with(radio.path.as_str())
                                    && item.text.as_deref() == Some(label)
                            })
                            .unwrap();
                        let expected = text.measure(label, roles::SMALL.medium().style(), 1.0).0;
                        assert!(
                            item.rect[2] + 0.5 >= expected,
                            "{group_key} {label} clips at {size:?}, dark={dark}: {} < {expected}",
                            item.rect[2]
                        );
                    }
                }
            }
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn colours_tab_lays_out_at_390_and_1280_in_light_and_dark_with_dot_label() {
        for (width, height) in [(390.0, 900.0), (1280.0, 900.0)] {
            for dark in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let mut rt = appearance_runtime(dir.path(), (width, height));
                rt.state.theme_mode = if dark {
                    sidenote::core::ThemeMode::Dark
                } else {
                    sidenote::core::ThemeMode::Light
                };
                assert!(appearance::set_token_colour(
                    &mut rt.state,
                    dark,
                    crate::ui::theme::ColourToken::Accent,
                    [47, 100, 128],
                ));
                rt.state.hex.shell.appearance.selected_token =
                    Some(crate::ui::theme::ColourToken::Accent);
                rt.state.hex.shell.appearance.token_input = TextEdit::new("#2f6480");
                tap_appearance(&mut rt, "settings-tab-1");
                assert_eq!(active(&rt.state), (Page::Appearance, 1));
                let elements = rt.elements();
                let find = |key: &str| {
                    elements
                        .iter()
                        .find(|item| item.key.as_deref() == Some(key))
                        .unwrap_or_else(|| panic!("missing {key} at {width} dark={dark}"))
                };
                let tab = find("sidenote-colours-tab");
                assert!(
                    tab.rect[0] + tab.rect[2] <= width + 1.0,
                    "overflow at {width} dark={dark}: {:?}",
                    tab.rect
                );
                assert!(find("colour-dot-accent").rect[2] > 0.0);
                let row = find("colour-row-accent");
                assert!(
                    row.label
                        .as_deref()
                        .is_some_and(|label| label.contains("changed")),
                    "missing changed label at {width} dark={dark}: {:?}",
                    row.label
                );
                let picker = find("colour-picker");
                assert!(
                    picker.rect[0] + picker.rect[2] <= width + 1.0,
                    "picker overflow at {width} dark={dark}: {:?}",
                    picker.rect
                );
            }
        }
    }

    #[test]
    fn accent_reset_keeps_the_other_colours() {
        use crate::ui::theme::ColourToken;

        let dir = tempfile::tempdir().unwrap();
        let mut rt = appearance_runtime(dir.path(), (1280.0, 2000.0));
        rt.set_system_dark(false);
        settle_appearance(&mut rt);
        assert!(rt.presented("my-theme-reset").is_none());
        for token in [ColourToken::Bg, ColourToken::Accent] {
            assert!(appearance::set_token_colour(
                &mut rt.state,
                false,
                token,
                [20, 40, 200],
            ));
        }
        settle_appearance(&mut rt);
        tap_appearance(&mut rt, "my-theme-reset");
        let changed = |rt: &rune::Runtime<State>, token| {
            appearance::token_is_changed(&rt.state, false, token)
        };
        assert!(!changed(&rt, ColourToken::Accent));
        assert!(changed(&rt, ColourToken::Bg));
        assert!(rt.presented("my-theme-reset").is_none());
    }

    #[test]
    fn colours_tab_says_when_a_colour_cannot_be_saved() {
        use crate::ui::theme::ColourToken;

        let dir = tempfile::tempdir().unwrap();
        let mut rt = appearance_runtime(dir.path(), (1280.0, 900.0));
        tap_appearance(&mut rt, "settings-tab-1");
        assert!(rt.presented("theme-save-failed").is_none());

        let saved = dir.path().join("local").join("ui.json");
        let _ = std::fs::remove_file(&saved);
        std::fs::create_dir_all(&saved).unwrap();
        for selected in [None, Some(ColourToken::Bg)] {
            rt.state.hex.shell.appearance.selected_token = selected;
            assert!(!appearance::set_token_colour(
                &mut rt.state,
                false,
                ColourToken::Bg,
                [1, 2, 3],
            ));
            settle_appearance(&mut rt);
            assert!(rt.presented("theme-save-failed").is_some());
        }

        std::fs::remove_dir(&saved).unwrap();
        assert!(appearance::set_token_colour(
            &mut rt.state,
            false,
            ColourToken::Bg,
            [1, 2, 3],
        ));
        settle_appearance(&mut rt);
        assert!(rt.presented("theme-save-failed").is_none());
    }

    #[test]
    fn look_shape_tab_says_when_a_change_cannot_be_saved() {
        let dir = tempfile::tempdir().unwrap();
        let mut rt = appearance_runtime(dir.path(), (1280.0, 900.0));
        tap_appearance(&mut rt, "settings-tab-2");
        assert!(rt.presented("theme-save-failed").is_none());

        let saved = dir.path().join("local").join("ui.json");
        let _ = std::fs::remove_file(&saved);
        std::fs::create_dir_all(&saved).unwrap();
        let mut next = appearance::look_shape(&rt.state);
        next.app_font = sidenote::core::AppFont::Inter;
        assert!(!appearance::set_look_shape(&mut rt.state, next));
        assert_eq!(rt.state.app_font, sidenote::core::AppFont::Figtree);
        settle_appearance(&mut rt);
        assert!(rt.presented("theme-save-failed").is_some());

        std::fs::remove_dir(&saved).unwrap();
        assert!(appearance::set_look_shape(&mut rt.state, next));
        assert_eq!(rt.state.app_font, sidenote::core::AppFont::Inter);
        settle_appearance(&mut rt);
        assert!(rt.presented("theme-save-failed").is_none());
    }

    #[test]
    fn models_and_agents_frame_subtitle() {
        assert_eq!(
            Page::Helpers.subtitle(),
            Some("The agents Sidenote uses to answer and write your notes")
        );
    }

    #[test]
    fn theme_file_messages_align_with_the_label_inside_the_card() {
        let _paths = crate::test_paths::scoped();
        let dir = tempfile::tempdir().unwrap();
        let mut rt = appearance_runtime(dir.path(), (1280.0, 2400.0));
        for saved in [false, true] {
            if saved {
                tap_appearance(&mut rt, "theme-customise");
                theme_file_event(&mut rt.state, ThemeFileMsg::Saved(Ok(Some(()))));
                settle_appearance(&mut rt);
            }
            let elements = rt.elements();
            let label = elements
                .iter()
                .find(|e| !e.exiting && e.text.as_deref() == Some("Theme file"))
                .unwrap();
            let find = |key: &str| {
                elements
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some(key))
            };
            let section = find("theme-file-section").unwrap().rect;
            let hint = find("theme-file-save-hint");
            assert_eq!(hint.is_none(), saved);
            let message = if saved {
                find("theme-file-status")
            } else {
                hint
            }
            .unwrap()
            .rect;
            assert_eq!(message[0], label.rect[0]);
            assert!(message[1] + message[3] < section[1] + section[3]);
        }
    }

    #[test]
    fn theme_file_row_lays_out_at_390_and_1280_in_light_and_dark() {
        for (width, height) in [(390.0, 900.0), (1280.0, 900.0)] {
            for dark in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let mut rt = appearance_runtime(dir.path(), (width, height));
                rt.state.theme_mode = if dark {
                    sidenote::core::ThemeMode::Dark
                } else {
                    sidenote::core::ThemeMode::Light
                };
                settle_appearance(&mut rt);
                let elements = rt.elements();
                let find = |key: &str| {
                    elements
                        .iter()
                        .find(|item| item.key.as_deref() == Some(key))
                        .unwrap_or_else(|| panic!("missing {key} at {width} dark={dark}"))
                };
                let row = find("theme-file-row");
                let own = find("theme-customise-row");
                assert!(own.rect[1] < row.rect[1]);
                assert_eq!(own.rect[0], row.rect[0]);
                assert_eq!(own.rect[2], row.rect[2]);
                assert!(
                    row.rect[0] + row.rect[2] <= width + 1.0,
                    "theme-file-row overflow at {width} dark={dark}: {:?}",
                    row.rect
                );
                assert!(find("theme-file-open").rect[2] > 0.0);
                assert!(find("theme-file-save").rect[2] > 0.0);
            }
        }
    }

    #[test]
    fn appearance_theme_label_and_search_keywords_are_platform_aware() {
        assert_eq!(appearance::system_mode_label(true), "Match Windows");
        assert_eq!(appearance::system_mode_label(false), "Match system");
        let expected = if cfg!(windows) {
            "Match Windows"
        } else {
            "Match system"
        };
        assert_eq!(appearance::SYSTEM_MODE_LABEL, expected);

        let entries = app_index();
        let destination = entries
            .iter()
            .find(|item| item.key == "sidenote-theme-mode")
            .unwrap();
        assert_eq!(destination.page, Page::Appearance);
        for query in ["windows", "system", "match windows", "match system"] {
            assert!(
                matches(destination, query),
                "{query} should match theme mode"
            );
        }
    }

    #[test]
    fn appearance_search_and_keyboard_allow_retry_after_save_failure() {
        use rune::Key;

        if run_appearance_test("appearance_search_and_keyboard_allow_retry_after_save_failure") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        UiPrefs::save_theme_mode(root.path(), ThemeMode::Dark).unwrap();
        let mut state = appearance_state(root.path());
        navigate(&mut state, Page::General, 0);
        state.hex.filter = TextEdit::new("match windows");
        let mut rt = settings_runtime(state, (1280.0, 800.0));
        tap_appearance(&mut rt, "find-setting-sidenote-theme-mode");
        assert_eq!(active(&rt.state), (Page::Appearance, 0));
        assert_eq!(
            rt.state.hex.shell.highlighted.as_ref().unwrap().0,
            "sidenote-theme-mode"
        );
        assert_theme_tab_order(&mut rt, "theme-mode-dark");
        let file = root.path().join("local/ui.json");
        let prior = std::fs::read(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        rt.update(|_, tx| tx.focus("theme-mode-light", true));
        rt.frame(0.0);
        rt.key(Key::Text(" ".into()).into());
        settle_appearance(&mut rt);
        assert_theme_focus(&rt, "theme-mode-light");
        assert_eq!(rt.state.theme_mode, ThemeMode::Dark);
        assert!(file.is_dir());
        assert!(rt.elements().iter().any(|item| {
            item.role == "alert"
                && item.text.as_deref() == Some("Could not save the theme. Try again.")
        }));
        std::fs::remove_dir(&file).unwrap();
        std::fs::write(&file, prior).unwrap();
        assert_eq!(UiPrefs::load(root.path()).theme_mode, ThemeMode::Dark);
        rt.key(Key::Text(" ".into()).into());
        settle_appearance(&mut rt);
        assert_theme_focus(&rt, "theme-mode-light");
        assert_eq!(rt.state.theme_mode, ThemeMode::Light);
        assert!(!rt.state.hex.shell.theme_mode_save_failed);
        assert_eq!(UiPrefs::load(root.path()).theme_mode, ThemeMode::Light);
        isolated_process::acknowledge_pass();
    }

    fn appearance_undo_shortcut(shift: bool) -> rune::KeyEvent {
        rune::KeyEvent {
            key: rune::Key::Command('z'),
            mods: rune::Mods {
                cmd: true,
                ctrl: !cfg!(target_os = "macos"),
                logo: cfg!(target_os = "macos"),
                shift,
                ..rune::Mods::default()
            },
        }
    }

    #[test]
    fn appearance_undo_shortcut_reverses_two_changes_and_ignores_shift() {
        if run_appearance_test("appearance_undo_shortcut_reverses_two_changes_and_ignores_shift") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut rt = appearance_runtime(root.path(), (1280.0, 1200.0));
        rt.set_system_dark(false);
        rt.on_key = Some(crate::ui::on_key);
        settle_appearance(&mut rt);
        tap_appearance(&mut rt, "settings-tab-2");
        assert_eq!(active(&rt.state), (Page::Appearance, 2));

        let initial = rt.state.corners;
        tap_appearance(&mut rt, "look-corners-plus");
        let after_first = rt.state.corners;
        assert!(after_first > initial);
        tap_appearance(&mut rt, "look-corners-plus");
        let after_second = rt.state.corners;
        assert!(after_second > after_first);

        rt.key(appearance_undo_shortcut(true));
        settle_appearance(&mut rt);
        assert_eq!(rt.state.corners, after_second);

        rt.key(appearance_undo_shortcut(false));
        settle_appearance(&mut rt);
        assert_eq!(rt.state.corners, after_first);

        rt.key(appearance_undo_shortcut(false));
        settle_appearance(&mut rt);
        assert_eq!(rt.state.corners, initial);

        isolated_process::acknowledge_pass();
    }

    #[test]
    fn appearance_undo_shortcut_belongs_to_focused_text_field() {
        if run_appearance_test("appearance_undo_shortcut_belongs_to_focused_text_field") {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut rt = appearance_runtime(root.path(), (1280.0, 1200.0));
        rt.set_system_dark(false);
        rt.on_key = Some(crate::ui::on_key);
        settle_appearance(&mut rt);

        let before_theme = rt.state.light_theme;
        tap_appearance(&mut rt, "theme-light-sage");
        assert_eq!(rt.state.light_theme, sidenote::core::LightTheme::Sage);
        assert_ne!(rt.state.light_theme, before_theme);

        tap_appearance(&mut rt, "hex-filter");
        assert!(rt.state.hex.filter.focused);
        rt.key(rune::KeyEvent::from(rune::Key::Text("abc".into())));
        settle_appearance(&mut rt);
        assert_eq!(rt.state.hex.filter.text, "abc");

        rt.key(appearance_undo_shortcut(false));
        settle_appearance(&mut rt);
        assert_eq!(rt.state.hex.filter.text, "");
        assert_eq!(rt.state.light_theme, sidenote::core::LightTheme::Sage);

        rt.key(appearance_undo_shortcut(false));
        settle_appearance(&mut rt);
        assert_eq!(rt.state.light_theme, sidenote::core::LightTheme::Sage);

        tap_appearance(&mut rt, "my-theme-accent-input");
        rt.key(rune::KeyEvent::from(rune::Key::Text("1".into())));
        settle_appearance(&mut rt);
        rt.key(appearance_undo_shortcut(false));
        settle_appearance(&mut rt);
        assert_eq!(rt.state.light_theme, sidenote::core::LightTheme::Sage);

        rt.key(appearance_undo_shortcut(false));
        settle_appearance(&mut rt);
        assert_eq!(rt.state.light_theme, sidenote::core::LightTheme::Sage);

        rt.update(|_, tx| tx.blur());
        settle_appearance(&mut rt);
        rt.key(appearance_undo_shortcut(false));
        settle_appearance(&mut rt);
        assert_eq!(rt.state.light_theme, before_theme);

        isolated_process::acknowledge_pass();
    }

    #[test]
    fn clicking_settings_search_result_clears_focus_like_enter_and_allows_undo() {
        if run_appearance_test(
            "clicking_settings_search_result_clears_focus_like_enter_and_allows_undo",
        ) {
            return;
        }
        let focused_path = |rt: &rune::Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|item| item.focused)
                .map(|item| item.path)
        };
        let open_and_search = |root: &std::path::Path| {
            let mut rt = appearance_runtime(root, (1280.0, 1200.0));
            rt.set_system_dark(false);
            rt.on_key = Some(crate::ui::on_key);
            settle_appearance(&mut rt);
            tap_appearance(&mut rt, "my-theme-accent-input");
            rt.key(rune::KeyEvent {
                key: rune::Key::Command('a'),
                mods: rune::Mods {
                    cmd: true,
                    ctrl: !cfg!(target_os = "macos"),
                    logo: cfg!(target_os = "macos"),
                    ..rune::Mods::default()
                },
            });
            rt.key(rune::KeyEvent::from(rune::Key::Text("#ff0000".into())));
            settle_appearance(&mut rt);
            tap_appearance(&mut rt, "my-theme-accent-apply");
            assert_eq!(rt.state.light_theme_accent, Some([0xff, 0x00, 0x00]));
            tap_appearance(&mut rt, "hex-filter");
            assert!(rt.state.hex.filter.focused);
            rt.key(rune::KeyEvent::from(rune::Key::Text("links".into())));
            settle_appearance(&mut rt);
            assert!(rt.find("find-setting-colour-row-link").is_some());
            rt
        };

        let click_root = tempfile::tempdir().unwrap();
        let mut click_rt = open_and_search(click_root.path());
        tap_appearance(&mut click_rt, "find-setting-colour-row-link");
        assert_eq!(active(&click_rt.state), (Page::Appearance, 1));
        assert!(!click_rt.state.hex.filter.focused);
        assert_eq!(click_rt.state.hex.filter.text, "");

        let enter_root = tempfile::tempdir().unwrap();
        let mut enter_rt = open_and_search(enter_root.path());
        enter_rt.key(rune::KeyEvent::from(rune::Key::Enter));
        settle_appearance(&mut enter_rt);
        assert_eq!(active(&enter_rt.state), (Page::Appearance, 1));
        assert!(!enter_rt.state.hex.filter.focused);
        assert_eq!(enter_rt.state.hex.filter.text, "");

        assert_eq!(focused_path(&click_rt), None);
        assert_eq!(focused_path(&click_rt), focused_path(&enter_rt));

        click_rt.key(appearance_undo_shortcut(false));
        settle_appearance(&mut click_rt);
        assert_eq!(click_rt.state.light_theme_accent, None);

        enter_rt.key(appearance_undo_shortcut(false));
        settle_appearance(&mut enter_rt);
        assert_eq!(enter_rt.state.light_theme_accent, None);

        for rt in [&mut click_rt, &mut enter_rt] {
            rt.key(rune::KeyEvent::from(rune::Key::Tab));
            settle_appearance(rt);
            let elements = rt.elements();
            let section = elements
                .iter()
                .find(|item| !item.exiting && item.key.as_deref() == Some("sidenote-colours-tab"))
                .unwrap();
            assert!(
                elements.iter().any(|item| !item.exiting
                    && item.focused
                    && item.path.starts_with(&section.path))
            );
        }

        isolated_process::acknowledge_pass();
    }

    #[test]
    fn narrow_drawer_closes_via_header_toggle_or_scrim() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.open_hex();
        let mut rt = settings_runtime(state, (390.0, 844.0));
        rt.set_system_dark(false);
        rt.settle_all();
        rt.frame(0.0);
        tap_key(&mut rt, "sidebar-toggle");
        let elements = rt.elements();
        let [_, y, _, h] = element_rect(&elements, "page-header");
        for key in ["settings-drawer", "settings-scrim"] {
            let [_, top, _, height] = element_rect(&elements, key);
            assert_eq!((top, top + height), (y + h, 844.0), "{key}");
        }
        let patch = element_rect(&elements, "phone-drawer-titlebar-patch");
        for (got, want) in patch.iter().zip([0.0, 0.0, 204.0, 48.0]) {
            assert!((got - want).abs() <= 0.5, "patch {patch:?}");
        }
        let fill_of = |key: &str| {
            elements
                .iter()
                .find(|element| element.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
                .fill
        };
        let page = crate::ui::theme::palette(false);
        let sidebar = crate::ui::theme::sidebar_palette(false, page);
        assert_eq!(
            fill_of("phone-drawer-titlebar-patch"),
            fill_of("settings-drawer")
        );
        assert_eq!(fill_of("settings-drawer"), sidebar.side);
        let header = element_rect(&elements, "page-header");
        let toggle = elements
            .iter()
            .find(|element| element.key.as_deref() == Some("sidebar-toggle"))
            .expect("header toggle");
        assert!(toggle.rect[0] + toggle.rect[2] <= 204.0 + 0.5);
        assert!(toggle.rect[1] >= header[1] - 0.5);
        let (x, y) = rt.find("sidebar-toggle").unwrap();
        rt.pointer_down(x, y);
        rt.frame(0.0);
        assert!(rt.state.sidebar_is_open(), "waits for the toggle's release");
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(!rt.state.sidebar_is_open());
        rt.settle_all();
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .all(|element| element.key.as_deref() != Some("phone-drawer-titlebar-patch")),
            "the patch leaves with the drawer"
        );

        tap_key(&mut rt, "sidebar-toggle");
        rt.pointer_down(370.0, 200.0);
        rt.pointer_up(370.0, 200.0);
        rt.frame(0.0);
        assert!(!rt.state.sidebar_is_open());
        rt.settle_all();
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .all(|element| element.key.as_deref() != Some("phone-drawer-titlebar-patch")),
            "the patch leaves with the drawer"
        );
    }

    #[test]
    fn narrow_settings_drawer_tabs_stay_in_the_drawer() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.open_hex();
        let mut rt = settings_runtime(state, (390.0, 844.0));
        rt.on_key = Some(crate::ui::on_key);
        rt.set_system_dark(false);
        rt.settle_all();
        rt.frame(0.0);
        tap_key(&mut rt, "sidebar-toggle");
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("settings-drawer").is_some());
        let body = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("settings-header-back"))
            .expect("body control behind the scrim");
        assert!(body.inert, "the body behind the scrim is inert");
        rt.update(|_, tx| tx.focus("sidebar-toggle", true));
        rt.frame(0.05);
        let focused_path = |rt: &rune::Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|element| element.focused)
                .map(|element| element.path)
        };
        for shift in [false, true] {
            for _ in 0..16 {
                rt.key(rune::KeyEvent {
                    key: rune::Key::Tab,
                    mods: rune::Mods {
                        shift,
                        ..rune::Mods::default()
                    },
                });
                rt.frame(0.05);
                let path = focused_path(&rt).expect("a drawer control keeps focus");
                assert!(
                    path.contains("settings-drawer"),
                    "Tab with shift={shift} left the drawer: {path}"
                );
            }
        }
    }

    #[test]
    fn search_shortcuts_reopen_and_focus_settings_navigation() {
        use rune::{Key, KeyEvent, Mods};

        for key in [Key::Command('f'), Key::Text("/".into())] {
            for width in [590.0, 1334.0] {
                crate::test_paths::isolate();
                let mut state = State::new();
                state.open_hex();
                state.hex.shell.nav_hidden = true;
                let mut rt = settings_runtime(state, (width, 844.0));
                rt.on_key = Some(crate::ui::on_key);
                assert!(rt.find("hex-filter").is_none());
                rt.key(KeyEvent {
                    key: key.clone(),
                    mods: Mods::default(),
                });
                rt.settle_all();
                rt.frame(0.0);
                assert!(rt.find("hex-filter").is_some());
                rt.key(KeyEvent {
                    key: Key::Text("sound".into()),
                    mods: Mods::default(),
                });
                rt.frame(0.0);
                assert_eq!(rt.state.hex.filter.text, "sound");
            }
        }
    }

    fn element_rect(elements: &[rune::ElementInfo], key: &str) -> [f32; 4] {
        elements
            .iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
            .rect
    }

    fn row_shows_text(elements: &[rune::ElementInfo], key: &str, text: &str) -> bool {
        let Some(row) = elements
            .iter()
            .find(|element| element.key.as_deref() == Some(key))
        else {
            return false;
        };
        let inside = format!("{}/", row.path);
        elements.iter().any(|element| {
            element.path.starts_with(&inside) && element.text.as_deref() == Some(text)
        })
    }

    fn choose_select(rt: &mut rune::Runtime<State>, trigger: &str, option: usize) {
        tap_key(rt, trigger);
        rt.settle_all();
        rt.frame(0.0);
        let key = format!("option{option}");
        tap_key(rt, &key);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn choose_tasks_layout(rt: &mut rune::Runtime<State>, option: usize) {
        choose_select(rt, "work-tasks-layout-select-trigger", option);
    }

    fn select_options(rt: &mut rune::Runtime<State>, trigger: &str) -> Vec<String> {
        tap_key(rt, trigger);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        elements
            .iter()
            .filter(|element| {
                element
                    .key
                    .as_deref()
                    .is_some_and(|key| key.starts_with("option"))
            })
            .filter_map(|element| element.label.clone())
            .collect()
    }

    #[test]
    fn work_tasks_page_is_listed_under_your_work() {
        for size in [(1334.0, 900.0), (390.0, 844.0)] {
            let state = work_tasks_state(None);
            let mut rt = settings_runtime(state, size);
            if size.0 < DRAWER_AT {
                tap_key(&mut rt, "sidebar-toggle");
                rt.settle_all();
                rt.frame(0.0);
            }
            let elements = rt.elements();
            let heading = element_rect(&elements, "settings-heading-your-work");
            let page = element_rect(&elements, "settings-page-Tasks");
            let next = element_rect(&elements, "settings-heading-ask-and-agents");
            assert!(heading[1] < page[1], "{size:?}: heading above page");
            assert!(page[1] < next[1], "{size:?}: page before Ask and agents");
            assert!(
                row_shows_text(&elements, "settings-heading-your-work", "Your work"),
                "{size:?}: heading label"
            );
        }
    }

    #[test]
    fn work_tasks_page_hides_when_tasks_are_off() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.tasks = false;
        state.open_hex();
        state.hex.section = Section::Tasks;
        let mut rt = settings_runtime(state, (1334.0, 900.0));
        assert_eq!(active(&rt.state), (Page::General, 0));
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .all(|element| element.key.as_deref() != Some("settings-page-Tasks"))
        );
        assert!(
            elements
                .iter()
                .all(|element| element.key.as_deref() != Some("settings-heading-your-work"))
        );
        rt.update(|s, _| s.hex.filter = TextEdit::new("board"));
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .all(|element| element.key.as_deref() != Some("find-setting-work-tasks-layout"))
        );

        rt.update(|s, _| {
            s.open_finder();
            s.finder_query = TextEdit::new("tasks");
            s.finder_changed();
        });
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(
            elements
                .iter()
                .filter(|element| {
                    element
                        .key
                        .as_deref()
                        .is_some_and(|key| key.starts_with("finder-row-"))
                })
                .all(|element| element.label.as_deref() != Some("Settings · Tasks")),
            "the finder offered Settings · Tasks with Tasks off"
        );
    }

    #[test]
    fn work_tasks_layout_row_writes_the_same_pref_as_the_toolbar() {
        for size in [(1334.0, 900.0), (390.0, 844.0)] {
            let root = tempfile::tempdir().unwrap();
            let state = work_tasks_state(Some(root.path()));
            let mut rt = settings_runtime(state, size);
            choose_tasks_layout(&mut rt, 1);
            assert_eq!(UiPrefs::load(root.path()).tasks_layout, TasksLayout::Board);
            assert_eq!(rt.state.tasks.layout, TasksLayout::Board);
            assert_eq!(rt.state.feature_error, None, "{size:?}");
            choose_tasks_layout(&mut rt, 0);
            assert_eq!(UiPrefs::load(root.path()).tasks_layout, TasksLayout::List);
            assert_eq!(rt.state.tasks.layout, TasksLayout::List);
            assert_eq!(rt.state.feature_error, None, "{size:?}");
        }
    }

    #[test]
    fn work_tasks_layout_save_failure_is_shown() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("local/ui.json")).unwrap();
        let mut state = work_tasks_state(Some(root.path()));
        // An earlier save's confirmation must not stay beside the error.
        state.hex.shell.saved = Some(Instant::now() + Duration::from_secs(60));
        let mut rt = settings_runtime(state, (1334.0, 900.0));
        choose_tasks_layout(&mut rt, 1);
        assert_eq!(
            rt.state.feature_error.as_deref(),
            Some("Could not save Tasks settings. Try again.")
        );
        assert!(rt.state.hex.shell.saved.is_none());
        // Going back to List must not pass because the unreadable file loads as List.
        choose_tasks_layout(&mut rt, 0);
        assert_eq!(
            rt.state.feature_error.as_deref(),
            Some("Could not save Tasks settings. Try again.")
        );
        assert!(rt.state.hex.shell.saved.is_none());
        let elements = rt.elements();
        assert!(
            elements.iter().any(|element| element.text.as_deref()
                == Some("Could not save Tasks settings. Try again.")),
            "the save failure is rendered"
        );
        assert!(
            elements
                .iter()
                .all(|element| element.text.as_deref() != Some("Saved")),
            "a failed save must not say Saved"
        );
    }

    #[test]
    fn work_tasks_grouping_row_lists_six_values_and_hides_project_without_projects() {
        for (projects, expected) in [
            (true, "Due date,Project,Meeting,Team,Status,Owner"),
            (false, "Due date,Meeting,Team,Status,Owner"),
        ] {
            let mut state = work_tasks_state(None);
            state.config.features.projects = projects;
            let mut rt = settings_runtime(state, (1334.0, 900.0));
            let options = select_options(&mut rt, "work-tasks-grouping-select-trigger");
            assert_eq!(options.join(","), expected);
        }
    }

    #[test]
    fn work_tasks_grouping_row_updates_tasks_and_saves() {
        let root = tempfile::tempdir().unwrap();
        let mut state = work_tasks_state(Some(root.path()));
        state.config.features.projects = true;
        let mut rt = settings_runtime(state, (1334.0, 900.0));
        choose_select(&mut rt, "work-tasks-grouping-select-trigger", 5);
        assert_eq!(rt.state.tasks.grouping, TaskGrouping::Owner);
        assert!(rt.state.tasks.grouping_loaded);
        assert_eq!(
            rt.state.tasks.store.load_grouping().ok(),
            Some(TaskGrouping::Owner)
        );
        assert_eq!(rt.state.feature_error, None);
    }

    #[test]
    fn work_tasks_grouping_row_shows_the_saved_value_before_tasks_ever_opened() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("local")).unwrap();
        let grouping = serde_json::to_string(&TaskGrouping::Owner).unwrap();
        std::fs::write(root.path().join("local/task-grouping.json"), grouping).unwrap();
        let state = work_tasks_state(Some(root.path()));
        assert!(!state.tasks.grouping_loaded);
        let mut rt = settings_runtime(state, (1334.0, 900.0));
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(row_shows_text(&elements, "work-tasks-grouping", "Owner"));
    }

    #[test]
    fn work_tasks_who_row_maps_three_choices_to_the_two_prefs() {
        for (option, mine, unassigned, label) in [
            (0, false, false, "Filters"),
            (1, true, false, "Filters: Mine"),
            (2, true, true, "Filters: Mine + unassigned"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut state = work_tasks_state(Some(root.path()));
            // Show must leave the saved Open filter alone, even when the page shows All.
            state.tasks.done = sidenote::core::DoneFilter::All;
            let mut rt = settings_runtime(state, (1334.0, 900.0));
            choose_select(&mut rt, "work-tasks-who-select-trigger", option);
            let prefs = UiPrefs::load(root.path());
            assert_eq!(
                (prefs.tasks_mine, prefs.tasks_include_unassigned),
                (mine, unassigned)
            );
            assert_eq!(prefs.tasks_done, sidenote::core::DoneFilter::Open);
            rt.update(|s, _| s.set_view(tasks::View::Tasks));
            rt.settle_all();
            rt.frame(0.0);
            let elements = rt.elements();
            let trigger = elements
                .iter()
                .find(|element| element.key.as_deref() == Some("task-filters"))
                .unwrap();
            assert_eq!(trigger.label.as_deref(), Some(label));
        }
    }

    #[test]
    fn work_tasks_rows_fit_at_phone_width() {
        let mut rt = settings_runtime(work_tasks_state(None), (390.0, 844.0));
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let scroll = element_rect(&elements, "hex-scroll");
        for key in ["work-tasks-layout", "work-tasks-grouping", "work-tasks-who"] {
            let row = element_rect(&elements, key);
            assert!(
                row[0] >= scroll[0] - 0.5 && row[0] + row[2] <= scroll[0] + scroll[2] + 0.5,
                "{key} overflows horizontally"
            );
        }
        let max = short_select_width(&rt.state, 180.0);
        for key in [
            "work-tasks-layout-select-trigger",
            "work-tasks-grouping-select-trigger",
            "work-tasks-who-select-trigger",
        ] {
            assert!(
                element_rect(&elements, key)[2] <= max + 0.5,
                "{key} is too wide"
            );
        }
    }

    #[test]
    fn work_tasks_grouping_save_failure_is_shown() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("local/task-grouping.json")).unwrap();
        let mut state = work_tasks_state(Some(root.path()));
        state.tasks.grouping_loaded = true;
        state.hex.shell.saved = Some(Instant::now() + Duration::from_secs(60));
        let mut rt = settings_runtime(state, (1334.0, 900.0));
        choose_select(&mut rt, "work-tasks-grouping-select-trigger", 4);
        assert_eq!(
            rt.state.feature_error.as_deref(),
            Some("Could not save Tasks settings. Try again.")
        );
        assert!(rt.state.hex.shell.saved.is_none());
    }

    #[test]
    fn work_tasks_grouping_waits_for_a_queued_save() {
        let root = tempfile::tempdir().unwrap();
        let mut state = work_tasks_state(Some(root.path()));
        let initial_grouping = state.tasks.grouping;
        state.tasks.grouping_loaded = true;
        state.edit_busy = true;
        let mut rt = settings_runtime(state, (1334.0, 900.0));
        tap_key(&mut rt, "work-tasks-grouping-select-trigger");
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(rt.state.hex.select_open, None);
        assert_eq!(rt.state.tasks.grouping, initial_grouping);
        assert!(!root.path().join("local/task-grouping.json").exists());
    }

    #[test]
    fn work_tasks_grouping_shows_due_date_for_a_saved_project_without_projects() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("local")).unwrap();
        let grouping = serde_json::to_string(&TaskGrouping::Project).unwrap();
        std::fs::write(root.path().join("local/task-grouping.json"), grouping).unwrap();
        let mut state = work_tasks_state(Some(root.path()));
        state.config.features.projects = false;
        let rt = settings_runtime(state, (1334.0, 900.0));
        let elements = rt.elements();
        assert!(row_shows_text(&elements, "work-tasks-grouping", "Due date"));
    }

    #[test]
    fn work_tasks_who_save_failure_is_shown() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("local/ui.json")).unwrap();
        let mut state = work_tasks_state(Some(root.path()));
        state.hex.shell.saved = Some(Instant::now() + Duration::from_secs(60));
        let mut rt = settings_runtime(state, (1334.0, 900.0));
        choose_select(&mut rt, "work-tasks-who-select-trigger", 1);
        assert_eq!(
            rt.state.feature_error.as_deref(),
            Some("Could not save Tasks settings. Try again.")
        );
        assert!(rt.state.hex.shell.saved.is_none());
    }

    #[test]
    fn work_tasks_search_finds_the_row() {
        let mut rt = settings_runtime(work_tasks_state(None), (1334.0, 900.0));
        rt.update(|s, _| {
            navigate(s, Page::Meetings, 0);
            s.hex.filter = TextEdit::new("board");
        });
        rt.settle_all();
        rt.frame(0.0);
        // Click the rendered result, so a broken handler or scroll fails here.
        tap_key(&mut rt, "find-setting-work-tasks-layout");
        rt.settle_all();
        rt.frame(0.0);
        assert_eq!(active(&rt.state), (Page::Tasks, 0));
        assert_eq!(
            rt.state.hex.shell.highlighted.as_ref().unwrap().0,
            "work-tasks-layout"
        );
        let elements = rt.elements();
        let [_, top, _, height] = element_rect(&elements, "hex-scroll");
        let [_, y, _, h] = element_rect(&elements, "work-tasks-layout");
        assert!(y >= top && y + h <= top + height, "the row is on screen");
    }

    #[test]
    fn work_tasks_page_leaves_the_last_row_clear() {
        let state = work_tasks_state(None);
        let mut rt = settings_runtime(state, (390.0, 844.0));
        rt.update(|s, _| crate::ui::scene_agents(s, crate::ui::ALL_AGENTS));
        rt.settle_all();
        rt.frame(0.0);
        // Settings hides Ask at the root: no pill or dock mounts on this page.
        assert!(rt.find("ask-overlay").is_none());
        assert!(rt.find("ask-pill").is_none());
        assert!(rt.find("ask-input").is_none());
        // The last Work tasks row still ends inside the scrolled viewport.
        let elements = rt.elements();
        let [_, scroll_y, _, scroll_h] = element_rect(&elements, "hex-scroll");
        let [_, y, _, h] = element_rect(&elements, "work-tasks-who");
        assert!(
            y >= scroll_y && y + h <= scroll_y + scroll_h,
            "the last row is on screen"
        );
    }

    #[test]
    fn ask_rows_have_distinct_requested_lucide_icons_at_the_shared_stroke() {
        let rows = [
            ("ask-agent-row", "lucide-bot"),
            ("ask-model-row", "lucide-cpu"),
            ("ask-meeting-thinking-row", "lucide-timer"),
            ("ask-chat-thinking-row", "lucide-message-square"),
        ];
        let mut seen = HashSet::new();
        seen.insert(Page::Helpers.icon().name);
        assert_eq!(icons::STROKE_WIDTH, 2.0);
        for (key, name) in rows {
            let icon = row_icon(key);
            assert_eq!(icon.name, name);
            assert!(seen.insert(icon.name));
            assert!(icon.body.contains("stroke-width=\"2\""));
        }
    }
    #[test]
    fn old_hex_settings_are_reachable_or_retired_from_search() {
        let fixture: Fixture =
            serde_json::from_str(include_str!("../../../tools/ui-fixtures/hex.json")).unwrap();
        let mut state = State::new();
        state.hex.settings = fixture.settings;
        let entries = index_for_channel(&state, Channel::Dev);
        let mut retired = 0;
        let mut live = 0;
        for setting in &state.hex.settings {
            let (page, tab, _) = location(setting);
            assert!(Page::ALL.contains(&page), "{}", setting.key);
            assert!(tab < page.tabs().len().max(1), "{}", setting.key);
            assert_eq!(current(page.section(tab)), (page, tab));
            let key = if matches!(
                setting.key.as_str(),
                "meetings.audio_retention" | "labs.expire_meeting_audio"
            ) {
                "keep-audio".to_owned()
            } else {
                format!("hs-{}", setting.key)
            };
            if page == Page::Hex && tab == 0 {
                retired += 1;
                assert!(
                    entries.iter().all(|destination| destination.key != key),
                    "{} stayed searchable without a control",
                    setting.key
                );
            } else {
                live += 1;
                assert!(
                    entries.iter().any(|destination| destination.key == key),
                    "{} is not searchable",
                    setting.key
                );
            }
        }
        assert_eq!(retired, 9);
        assert_eq!(live, 15);
    }
    const PROXY_ROW: &str = "hs-labs.windows_proxy_sign_in";
    const PROXY_SWITCH: &str = "hs-sw-labs.windows_proxy_sign_in";
    const PROXY_NAME: &str = "Sign in to the proxy with your Windows account";

    fn proxy_sign_in(value: bool, writable: bool, available: bool) -> Setting {
        serde_json::from_value(serde_json::json!({
            "key": PROXY_SIGN_IN, "value": value, "kind": "bool", "writable": writable,
            "available": available, "about": "Synthetic proxy sign-in setting."
        }))
        .unwrap()
    }

    fn proxy_page(settings: Vec<Setting>, page: Page) -> rune::Runtime<State> {
        crate::test_paths::isolate();
        let mut state = State::new();
        (state.events_tx, state.events_rx) = std::sync::mpsc::channel();
        state.open_hex();
        navigate(&mut state, page, 0);
        state.hex.status = Some(Ok(super::super::notes_stop_tests::status(false)));
        state.hex.caps = Some([(Feature::SettingsSet, Support::Supported)].into());
        state.hex.settings = settings;
        settings_runtime(state, (1280.0, 6000.0))
    }

    fn proxy_switch_on(rt: &rune::Runtime<State>) -> Option<bool> {
        rt.accessibility_tree()
            .nodes
            .iter()
            .find(|(_, node)| {
                node.role() == rune::rune_a11y::Role::Switch && node.label() == Some(PROXY_NAME)
            })
            .and_then(|(_, node)| node.toggled())
            .map(|toggled| toggled == rune::rune_a11y::Toggled::True)
    }

    #[test]
    fn proxy_sign_in_shows_on_the_engine_tab_only_when_hex_offers_it() {
        let mut rt = proxy_page(vec![proxy_sign_in(false, true, true)], Page::Hex);
        let elements = rt.elements();
        for text in [
            PROXY_NAME,
            "For Hex's own downloads. Sidenote's model downloads don't use it.",
        ] {
            assert!(row_shows_text(&elements, PROXY_ROW, text), "{text}");
        }
        assert_eq!(proxy_switch_on(&rt), Some(false));

        for settings in [Vec::new(), vec![proxy_sign_in(false, true, false)]] {
            rt.update(move |s, _| s.hex.settings = settings);
            rt.settle_all();
            rt.frame(0.0);
            assert!(rt.find(PROXY_ROW).is_none());
            assert!(proxy_switch_on(&rt).is_none());
            assert!(
                index_for_channel(&rt.state, Channel::Dev)
                    .iter()
                    .all(|destination| destination.key != PROXY_ROW)
            );
        }
    }

    #[test]
    fn proxy_sign_in_has_one_home_beside_the_download_proxy() {
        let proxy: Setting = serde_json::from_value(serde_json::json!({
            "key": "network.proxy", "value": "", "kind": "text", "writable": true
        }))
        .unwrap();
        let sign_in = proxy_sign_in(true, true, true);
        let (page, tab, _) = location(&proxy);
        let (own_page, own_tab, _) = location(&sign_in);
        assert!((page, tab) == (own_page, own_tab));

        let rt = proxy_page(vec![sign_in], Page::Diagnostics);
        assert!(rt.find(PROXY_ROW).is_none());
        let found: Vec<_> = index_for_channel(&rt.state, Channel::Dev)
            .into_iter()
            .filter(|destination| destination.key == PROXY_ROW)
            .collect();
        assert_eq!(found.len(), 1);
        assert!(found[0].page == Page::Hex && found[0].tab == 0);
    }

    #[test]
    fn proxy_sign_in_failed_write_keeps_the_saved_value() {
        for saved in [false, true] {
            let mut rt = proxy_page(vec![proxy_sign_in(saved, true, true)], Page::Hex);
            tap_key(&mut rt, PROXY_SWITCH);
            assert_eq!(
                rt.state.hex.busy_keys,
                HashSet::from([PROXY_SIGN_IN.to_owned()])
            );
            assert!(row_shows_text(&rt.elements(), PROXY_ROW, "Saving."));

            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                let event = rt.state.events_rx.recv_timeout(left).expect("write reply");
                if let crate::ui::Event::Hex(Msg::Done(Action::Set(key), result)) = event {
                    assert_eq!(key, PROXY_SIGN_IN);
                    assert!(result.is_err(), "no Hex runs in this test");
                    rt.update(|s, _| s.hex_apply(Msg::Done(Action::Set(key), result)));
                    break;
                }
            }
            rt.settle_all();
            rt.frame(0.0);
            assert!(rt.state.hex.busy_keys.is_empty());
            let error = rt.state.hex.row_errors[PROXY_SIGN_IN].clone();
            assert!(row_shows_text(&rt.elements(), PROXY_ROW, &error));
            assert_eq!(proxy_switch_on(&rt), Some(saved));
        }
    }

    #[test]
    fn proxy_sign_in_read_only_has_no_switch() {
        let rt = proxy_page(vec![proxy_sign_in(true, false, true)], Page::Hex);
        assert!(row_shows_text(&rt.elements(), PROXY_ROW, "Read only."));
        assert!(rt.find(PROXY_SWITCH).is_none());
        assert!(proxy_switch_on(&rt).is_none());
    }

    #[test]
    fn connected_apps_search_and_navigation() {
        let entries = app_index();
        let destination = entries.iter().find(|d| d.key == "mcp-connect").unwrap();
        for query in ["MCP", "connect", "Claude", "Codex", "Cursor", "OpenCode"] {
            assert!(matches(destination, query), "{query}");
        }
        assert_eq!(destination.page, Page::ConnectedApps);
        assert_eq!(
            current(Page::ConnectedApps.section(0)),
            (Page::ConnectedApps, 0)
        );
        let pages: Vec<_> = Page::ALL.into_iter().collect();
        let index = pages.iter().position(|p| *p == Page::Helpers).unwrap();
        assert_eq!(pages[index + 1], Page::ConnectedApps);
    }

    #[test]
    fn privacy_connected_apps_disclosure_fits_and_opens_the_page_on_dev() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.open_hex();
        // Keep the navigation test from discovering apps on this machine.
        state.connection.busy = true;
        navigate(&mut state, Page::Privacy, 0);
        let mut rt = rune::Runtime::with_text(
            state,
            crate::ui::view,
            (390.0, 900.0),
            rune::Env::default(),
            rune::text::TextSystem::new(
                crate::ui::theme::fonts(),
                (crate::ui::theme::SANS, "Inter Variable"),
            ),
        );
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let disclosure = elements.iter().find(|element| {
            element
                .text
                .as_deref()
                .is_some_and(|text| text.starts_with("Connected apps can read meetings"))
        });
        let action = elements
            .iter()
            .find(|element| element.key.as_deref() == Some("privacy-connected-apps"));
        if CHANNEL == Channel::Stable {
            assert!(disclosure.is_none() && action.is_none());
            return;
        }
        let details = disclosure.unwrap().rect;
        let action = action.unwrap().rect;
        let summary = elements
            .iter()
            .find(|element| element.key.as_deref() == Some("ai-notes-settings"))
            .unwrap()
            .rect;
        assert!(details[1] > summary[1] + summary[3]);
        assert_eq!(action[0], details[0]);
        assert!(action[1] > details[1] + details[3]);
        assert!(action[0] + action[2] <= details[0] + details[2]);

        let x = action[0] + action[2] / 2.0;
        let y = action[1] + action[3] / 2.0;
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.2);
        assert_eq!(active(&rt.state), (Page::ConnectedApps, 0));
        assert!(rt.find("mcp-connect").is_some());
    }

    #[test]
    fn stable_hides_sync_and_external_app_setup() {
        let state = State::new();
        let destinations = index(&state);
        for page in [Page::Sync, Page::ConnectedApps] {
            assert!(!page.visible(Channel::Stable));
            assert!(page.visible(Channel::Dev));
            assert_eq!(
                destinations
                    .iter()
                    .any(|destination| destination.page == page),
                CHANNEL == Channel::Dev
            );
        }
        assert!(Page::Helpers.visible(Channel::Stable));
    }
    #[test]
    fn legacy_search_words_find_the_new_destinations() {
        let entries = app_index();
        for (query, key, page, tab) in [
            ("AI notes", "notes-options", Page::Meetings, 0),
            ("AI helpers", "ai-notes-settings", Page::Helpers, 0),
            ("Vocabulary", "hex-vocabulary", Page::Hex, 0),
            ("Teams", "settings-teams", Page::People, 0),
        ] {
            let result = entries.iter().find(|dest| dest.key == key).unwrap();
            assert!(matches(result, query));
            assert_eq!((result.page, result.tab), (page, tab));
        }
    }
    #[test]
    fn recording_rows_have_distinct_icons() {
        let keys = [
            "meetings.auto_start",
            "meetings.record_my_microphone",
            "languages-row",
            "vocabulary-row",
            "keep-audio",
            "meetings.retention",
            "meetings.silence_threshold",
            "meetings.output_folder",
        ];
        let mut names = HashSet::new();
        for key in keys {
            let icon = row_icon(key);
            assert!(names.insert(icon.name), "Repeated icon for {key}");
            assert_ne!(icon.name, icons::MEETINGS.name);
        }
        assert_eq!(row_icon("meetings.auto_start").name, "lucide-phone-call");
        assert_eq!(row_icon("notes-identity").name, "lucide-user-round");
        assert_eq!(row_icon("summary-template").name, "lucide-file-text");
    }
    #[test]
    fn old_deep_links_and_tab_limits_are_preserved() {
        assert_eq!(current(Section::AiNotes), (Page::Meetings, 0));
        assert_eq!(current(Section::Teams), (Page::People, 0));
        assert_eq!(current(Section::Model), (Page::Hex, 0));
        assert_eq!(current(Section::MeetingEngine), (Page::Hex, 0));
        assert_eq!(current(Section::Dictation), (Page::Hex, 1));
        assert_eq!(current(Section::Shortcuts), (Page::Hex, 2));
        assert_eq!(current(Section::Meetings), (Page::Hex, 3));
        assert_eq!(current(Section::Vocabulary), (Page::Hex, 0));
        assert_eq!(Page::Hex.name(), "Recording");
        for page in Page::ALL {
            assert!(page.tabs().len() <= 4);
            if page == Page::People {
                continue;
            }
            for tab in 0..page.tabs().len().max(1) {
                assert_eq!(current(page.section(tab)), (page, tab), "{}", page.name());
            }
        }
    }

    #[test]
    fn experimental_settings_search_finds_all_switches_with_experiments_off() {
        let mut state = State::new();
        for feature in AppFeature::EXPERIMENTAL {
            if state.config.features.enabled(feature) {
                state.config.features.toggle(feature);
            }
        }
        navigate(&mut state, Page::Experimental, 0);
        assert_eq!(active(&state), (Page::Experimental, 0));
        let entries = index(&state);
        let switches: Vec<_> = entries
            .iter()
            .filter(|entry| entry.page == Page::Experimental)
            .map(|entry| entry.name.as_str())
            .collect();
        let expected_experimental: Vec<_> = AppFeature::EXPERIMENTAL
            .into_iter()
            .filter(|feat| !is_general_feature(*feat))
            .map(AppFeature::name)
            .collect();
        assert_eq!(switches, expected_experimental);
        for feat in GENERAL_FEATURES {
            let key = format!("feature-{}", feat.name());
            assert!(
                entries
                    .iter()
                    .any(|entry| entry.key == key && entry.page == Page::General),
                "{key} should be in General"
            );
        }
        assert!(entries.iter().all(|entry| entry.page != Page::People));
        for key in [
            "feature-Daily check",
            "knowledge-base",
            "annotation-agent-row",
            "annotation-model-row",
            "engine-model-hi",
            "engine-model-te",
            "spoken-languages",
            "meeting-language-mode",
            "labs-process-windows",
            "engine-translation-model",
            "engine-prompt-translation",
        ] {
            assert!(entries.iter().all(|entry| entry.key != key), "{key}");
        }
        assert!(entries.iter().any(|entry| entry.key == "engine-model-en"));
    }

    #[test]
    fn recording_rows_have_no_picker_and_persist_system_audio() {
        let root = tempfile::tempdir().unwrap();
        crate::test_paths::isolate();
        let mut state = State::new();
        state.store.root = root.path().to_path_buf();
        state.open_hex();
        navigate(&mut state, Page::Hex, 1);
        assert!(state.hex.recorder_system_audio);
        let mut rt = settings_runtime(state, (1334.0, 900.0));
        for key in [
            "recorder-choice-row",
            "recorder-options",
            "recorder-hex",
            "recorder-native",
        ] {
            assert!(rt.find(key).is_none(), "{key}");
        }
        assert!(rt.find("recorder-system-audio-toggle").is_some());
        tap_key(&mut rt, "recorder-system-audio-toggle");
        assert!(!rt.state.hex.recorder_system_audio);
        assert!(!UiPrefs::load(root.path()).recorder_system_audio);
        rt.update(|s, _| navigate(s, Page::Hex, 3));
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.state.hex.recorder_discard_no_speech);
        tap_key(&mut rt, "recorder-no-speech-toggle");
        assert!(!rt.state.hex.recorder_discard_no_speech);
        assert!(!UiPrefs::load(root.path()).recorder_discard_no_speech);
        assert_eq!(rt.state.feature_error, None);
    }

    #[test]
    fn call_questions_are_off_until_turned_on_and_save() {
        let root = tempfile::tempdir().unwrap();
        let _scoped = crate::test_paths::scoped();
        let mut state = State::new();
        state.config = sidenote::core::Config::default();
        state.store.root = root.path().to_path_buf();
        state.open_hex();
        navigate(&mut state, Page::Hex, 3);
        let listed = |s: &State, key: &str| index(s).iter().any(|entry| entry.key == key);
        let saved = || {
            let config = sidenote::core::Config::load_in(root.path()).unwrap();
            (
                config.offer_to_record_calls,
                config.ask_to_stop_when_call_ends,
            )
        };
        let mut rt = settings_runtime(state, (1334.0, 900.0));
        assert!(rt.find("offer-calls-row").is_some());
        assert!(!rt.state.config.offer_to_record_calls, "off by default");
        assert!(listed(&rt.state, "offer-calls-row"));
        assert!(rt.find("call-end-row").is_none());
        assert!(!listed(&rt.state, "call-end-row"));

        tap_key(&mut rt, "offer-calls-toggle");
        assert_eq!(saved(), (true, true));
        assert!(rt.state.config.offer_to_record_calls);
        rt.settle_all();
        rt.frame(0.4);
        assert!(listed(&rt.state, "call-end-row"));
        tap_key(&mut rt, "call-end-toggle");
        assert_eq!(saved(), (true, false));

        tap_key(&mut rt, "offer-calls-toggle");
        assert_eq!(saved(), (false, false));
        rt.settle_all();
        rt.frame(0.8);
        assert!(rt.find("call-end-row").is_none());
        assert_eq!(rt.state.feature_error, None);
    }

    fn live_transcript_runtime(root: &std::path::Path, size: (f32, f32)) -> rune::Runtime<State> {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config = sidenote::core::Config::default();
        state.store.root = root.to_path_buf();
        state.open_hex();
        navigate(&mut state, Page::Hex, 3);
        settings_runtime(state, size)
    }

    #[test]
    fn live_transcript_switch_is_off_until_turned_on_and_stops_the_tool_again() {
        let name = "ui::hex::settings::tests::live_transcript_switch_is_off_until_turned_on_and_stops_the_tool_again";
        if isolated_process::run("SIDENOTE_LIVE_SWITCH_TEST", name, |_| {}) {
            return;
        }
        crate::test_paths::isolate();
        let root = sidenote::core::state_dir();
        let refused = || {
            let access = meetings_tools::Access::local_all();
            let args = serde_json::json!({});
            sidenote::core::agent_tools::call_with_access("live_transcript", args, &access)
                .is_err_and(|error| error.starts_with("Live reading is off."))
        };
        let mut rt = live_transcript_runtime(&root, (1334.0, 900.0));
        assert!(!rt.state.config.live_transcript_for_agents);
        assert!(refused(), "off by default");
        for on in [true, false] {
            tap_key(&mut rt, "live-transcript-agents-toggle");
            assert_eq!(rt.state.config.live_transcript_for_agents, on);
            let saved = sidenote::core::Config::load_in(&root).unwrap();
            assert_eq!(saved.live_transcript_for_agents, on);
            assert_eq!(refused(), !on);
            assert_eq!(rt.state.feature_error, None);
            rt.settle_all();
        }
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn live_transcript_switch_stays_off_when_the_save_fails() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("config.json")).unwrap();
        let mut rt = live_transcript_runtime(root.path(), (1334.0, 900.0));
        tap_key(&mut rt, "live-transcript-agents-toggle");
        assert!(!rt.state.config.live_transcript_for_agents);
        let failed = "Could not save recorder settings. Try again.";
        let elements = rt.elements();
        assert!(elements.iter().any(|e| e.text.as_deref() == Some(failed)));
    }

    #[test]
    fn live_transcript_warning_shows_without_pointing_at_it() {
        let warning = "When this is on, any agent on this PC can read any meeting while it's recording. What it reads goes to that agent's model provider.";
        for width in [390.0, 1334.0] {
            let root = tempfile::tempdir().unwrap();
            let rt = live_transcript_runtime(root.path(), (width, 900.0));
            let elements = rt.elements();
            let text = elements
                .iter()
                .find(|e| !e.exiting && e.text.as_deref() == Some(warning))
                .unwrap_or_else(|| panic!("no warning at {width}"));
            assert!(text.opacity > 0.9 && text.rect[2] > 0.0 && text.rect[3] > 0.0);
            assert!(text.rect[0] >= 0.0 && text.rect[0] + text.rect[2] <= width);
        }
    }

    #[test]
    fn microphone_options_key_by_endpoint_id_and_clear_a_stale_saved_id() {
        let devices = vec![
            ("mic-1".to_owned(), "USB Mic".to_owned()),
            ("mic-2".to_owned(), "USB Mic".to_owned()),
            ("mic-3".to_owned(), "Headset".to_owned()),
        ];
        let options = microphone_options(&devices);
        assert_eq!(
            options,
            vec![
                "System default".to_owned(),
                "USB Mic (mic-1)".to_owned(),
                "USB Mic (mic-2)".to_owned(),
                "Headset".to_owned(),
            ]
        );
        assert_eq!(
            microphone_id_for_label(&devices, "USB Mic (mic-2)"),
            Some("mic-2".to_owned())
        );
        assert_eq!(
            microphone_id_for_label(&devices, "Headset"),
            Some("mic-3".to_owned())
        );
        assert_eq!(microphone_id_for_label(&devices, "System default"), None);
        assert_eq!(
            microphone_current_label(&devices, Some("mic-2"), &options),
            "USB Mic (mic-2)"
        );
        assert_eq!(
            microphone_current_label(&devices, Some("gone"), &options),
            "System default"
        );

        let root = tempfile::tempdir().unwrap();
        let mut state = State::new();
        state.store.root = root.path().to_path_buf();
        state.hex.recorder_microphone = Some("gone".to_owned());
        show_recorder_microphones(&mut state, None);
        assert_eq!(state.hex.recorder_microphone.as_deref(), Some("gone"));
        show_recorder_microphones(&mut state, Some(devices));
        assert_eq!(state.hex.recorder_microphone, None);
        assert_eq!(UiPrefs::load(root.path()).recorder_microphone, None);
    }

    #[test]
    fn microphones_are_listed_in_the_background_once() {
        let mut state = State::new();
        (state.events_tx, state.events_rx) = std::sync::mpsc::channel();
        state.hex.recorder_microphone = Some("mic-1".to_owned());
        refresh_recorder_microphones(&mut state);
        assert!(state.hex.shell.recorder_microphones_loaded);
        assert_eq!(state.hex.recorder_microphone.as_deref(), Some("mic-1"));
        let answer = state.events_rx.recv_timeout(Duration::from_secs(30));
        assert!(matches!(
            answer,
            Ok(crate::ui::Event::Hex(Msg::RecordingMicrophones(_)))
        ));
    }

    #[test]
    fn an_app_is_never_mistaken_for_another_source() {
        use sidenote_recorder::capture::audio_source::{SourceChoice, SourceEntry};
        let apps = [
            ("1", "Calls"),
            ("2", "Calls"),
            ("3", "Calls (1)"),
            ("4", ALL_SYSTEM_AUDIO),
        ]
        .map(|(id, name)| SourceEntry {
            id: id.to_owned(),
            name: name.to_owned(),
        });
        for app in &apps {
            let label = app_label(&apps, app);
            let choice = system_source_for_label(&apps, &SourceChoice::All, &label);
            assert_eq!(choice.app_id(), Some(app.id.as_str()), "{label}");
        }
        let saved = system_source_for_label(&apps, &SourceChoice::All, "Calls (2)");
        assert_eq!(system_source_for_label(&apps, &saved, "gone"), saved);
    }

    #[test]
    fn system_source_options_disambiguate_apps_and_keep_a_saved_absent_app() {
        use sidenote_recorder::capture::audio_source::{SourceChoice, SourceEntry};
        let apps = vec![
            SourceEntry {
                id: "1".to_owned(),
                name: "Calls".to_owned(),
            },
            SourceEntry {
                id: "2".to_owned(),
                name: "Calls".to_owned(),
            },
            SourceEntry {
                id: "3".to_owned(),
                name: "Music".to_owned(),
            },
        ];
        assert_eq!(
            system_source_options(&apps, &SourceChoice::All),
            vec![
                "All system audio".to_owned(),
                "Calls (1)".to_owned(),
                "Calls (2)".to_owned(),
                "Music".to_owned(),
            ]
        );
        assert_eq!(
            system_source_for_label(&apps, &SourceChoice::All, "Calls (2)"),
            SourceChoice::App {
                id: "2".to_owned(),
                name: "Calls".to_owned(),
            }
        );
        assert_eq!(
            system_source_for_label(&apps, &SourceChoice::All, "Music"),
            SourceChoice::App {
                id: "3".to_owned(),
                name: "Music".to_owned(),
            }
        );
        let saved = SourceChoice::App {
            id: "gone".to_owned(),
            name: "Old player".to_owned(),
        };
        assert_eq!(
            system_source_current_label(&apps, &saved),
            "Old player (not playing now)"
        );
        assert_eq!(
            system_source_options(&apps, &saved).last().unwrap(),
            "Old player (not playing now)"
        );
        assert_eq!(
            system_source_for_label(&apps, &saved, "Old player (not playing now)"),
            saved
        );
    }

    #[test]
    fn recording_system_source_row_shows_only_with_system_audio_and_persists_choice() {
        use sidenote_recorder::capture::audio_source::{SourceChoice, SourceEntry};
        let root = tempfile::tempdir().unwrap();
        crate::test_paths::isolate();
        let mut state = State::new();
        state.store.root = root.path().to_path_buf();
        state.open_hex();
        navigate(&mut state, Page::Hex, 1);
        state.hex.shell.recorder_apps = vec![SourceEntry {
            id: "app-1".to_owned(),
            name: "Calls".to_owned(),
        }];
        state.hex.shell.recorder_apps_loaded = true;
        let mut rt = settings_runtime(state, (1334.0, 900.0));
        assert!(rt.find("recorder-system-source-row").is_some());
        let says = |text: &str| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref().is_some_and(|shown| shown.contains(text)))
        };
        assert_eq!(says("another app it started plays"), cfg!(windows));
        assert_eq!(says("sounds under 200 ms"), cfg!(windows));
        assert_eq!(says("app's path cannot be read"), cfg!(not(windows)));
        tap_key(&mut rt, "recorder-system-audio-toggle");
        assert!(rt.find("recorder-system-source-row").is_none());
        tap_key(&mut rt, "recorder-system-audio-toggle");
        assert!(rt.find("recorder-system-source-row").is_some());
        set_recorder_system_source(
            &mut rt.state,
            SourceChoice::App {
                id: "app-1".to_owned(),
                name: "Calls".to_owned(),
            },
        );
        assert_eq!(
            UiPrefs::load(root.path()).recorder_system_source,
            SourceChoice::App {
                id: "app-1".to_owned(),
                name: "Calls".to_owned(),
            }
        );
    }

    #[test]
    fn general_features_group_holds_four_switches_and_experimental_excludes_them() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.hex_open = true;
        navigate(&mut state, Page::General, 0);
        let rt = settings_runtime(state, (1280.0, 900.0));
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some("Features"))
        );
        for key in [
            "feature-Tasks",
            "feature-People",
            "feature-Projects",
            "feature-Memory",
        ] {
            assert!(rt.find(key).is_some(), "{key} missing from General");
        }
        for (key, needle) in [
            ("feature-People", "Experimental."),
            ("feature-Projects", "Experimental."),
            ("feature-Memory", "Experimental."),
        ] {
            let desc = match key {
                "feature-People" => feature_description(AppFeature::People),
                "feature-Projects" => feature_description(AppFeature::Projects),
                _ => feature_description(AppFeature::Memory),
            };
            assert!(desc.contains(needle), "{key} missing experimental marker");
        }

        let mut exp = State::new();
        exp.hex_open = true;
        navigate(&mut exp, Page::Experimental, 0);
        let rt_exp = settings_runtime(exp, (1280.0, 900.0));
        for key in [
            "feature-Tasks",
            "feature-People",
            "feature-Projects",
            "feature-Memory",
        ] {
            assert!(
                rt_exp.find(key).is_none(),
                "{key} should not be in Experimental"
            );
        }
        assert!(rt_exp.find("feature-Annotations and pictures").is_some());
    }

    #[test]
    fn feature_toggles_save_same_config_keys() {
        let root = tempfile::tempdir().unwrap();
        crate::test_paths::isolate();
        let mut state = State::new();
        state.store.root = root.path().to_path_buf();
        std::fs::write(
            root.path().join("config.json"),
            r#"{"version":1,"features":{},"notes":{}}"#,
        )
        .unwrap();
        state.config = sidenote::core::Config::load_in(root.path()).unwrap();
        for feat in GENERAL_FEATURES {
            let before = state.config.features.enabled(feat);
            state.toggle_feature(feat);
            let loaded = sidenote::core::Config::load_in(root.path()).unwrap();
            assert_eq!(loaded.features.enabled(feat), !before, "{:?}", feat);
        }
    }

    #[test]
    fn feature_search_and_legacy_aliases_land_and_highlight() {
        crate::test_paths::isolate();
        let mut state = State::new();
        for (query, expected_page, expected_key) in [
            ("features.memory", Page::General, "feature-Memory"),
            ("features.projects", Page::General, "feature-Projects"),
            ("features.tasks", Page::General, "feature-Tasks"),
        ] {
            state.hex.filter = TextEdit::new(query);
            let dest = results(&state)
                .into_iter()
                .find(|d| d.key == expected_key)
                .unwrap_or_else(|| panic!("{query} did not match {expected_key}"));
            assert_eq!(dest.page, expected_page);
            jump(&mut state, dest);
            assert_eq!(active(&state), (expected_page, 0));
            assert_eq!(
                state.hex.shell.highlighted.as_ref().unwrap().0,
                expected_key
            );
        }
        let dev_entries = index_for_channel(&state, Channel::Dev);
        let other = dev_entries
            .into_iter()
            .find(|d| d.key == "feature-Other devices")
            .unwrap();
        assert_eq!(other.page, Page::Sync);
        assert!(other.words.contains("features.other_devices"));
        if CHANNEL == Channel::Dev {
            jump(&mut state, other);
            assert_eq!(active(&state), (Page::Sync, 0));
            assert_eq!(
                state.hex.shell.highlighted.as_ref().unwrap().0,
                "feature-Other devices"
            );
        }
    }

    #[test]
    fn daily_check_notice_shows_only_when_memory_off_and_links_to_memory() {
        crate::test_paths::isolate();
        let mut on_state = State::new();
        on_state.hex_open = true;
        on_state.config.features.memory = true;
        on_state.config.features.daily_check = true;
        navigate(&mut on_state, Page::Meetings, 1);
        let rt_on = settings_runtime(on_state, (1280.0, 900.0));
        assert!(rt_on.find("feature-Daily check").is_some());
        assert!(rt_on.find("daily-check-memory-notice").is_none());
        assert!(rt_on.find("daily-check-memory-link").is_none());

        let mut off_state = State::new();
        off_state.hex_open = true;
        off_state.config.features.memory = false;
        off_state.config.features.daily_check = true;
        navigate(&mut off_state, Page::Meetings, 1);
        let mut rt_off = settings_runtime(off_state, (1280.0, 900.0));
        assert!(rt_off.find("feature-Daily check").is_some());
        assert!(rt_off.find("daily-check-memory-notice").is_some());
        assert!(rt_off.find("daily-check-memory-link").is_some());
        assert!(rt_off.state.config.features.daily_check);
        tap_key(&mut rt_off, "daily-check-memory-link");
        assert_eq!(active(&rt_off.state), (Page::General, 0));
        assert_eq!(
            rt_off.state.hex.shell.highlighted.as_ref().unwrap().0,
            "feature-Memory"
        );
        assert!(rt_off.state.config.features.daily_check);
    }

    #[test]
    fn daily_check_switch_with_memory_off_reflects_and_toggles_saved_value() {
        crate::test_paths::isolate();
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("config.json"),
            r#"{"version":1,"features":{"memory":false,"daily_check":true},"notes":{}}"#,
        )
        .unwrap();
        let mut state = State::new();
        state.store.root = root.path().to_path_buf();
        state.config = sidenote::core::Config::load_in(root.path()).unwrap();
        state.hex_open = true;
        navigate(&mut state, Page::Meetings, 1);
        let mut rt = settings_runtime(state, (1280.0, 900.0));
        let switch_toggled = |rt: &rune::Runtime<State>| {
            rt.accessibility_tree()
                .nodes
                .iter()
                .find(|(_, node)| {
                    node.role() == rune::rune_a11y::Role::Switch
                        && node.label() == Some("Daily check")
                })
                .and_then(|(_, node)| node.toggled())
        };
        let daily_tab_selected = |rt: &rune::Runtime<State>| {
            rt.accessibility_tree().nodes.iter().any(|(_, node)| {
                node.role() == rune::rune_a11y::Role::Tab
                    && node.label() == Some("Daily check")
                    && node.is_selected() == Some(true)
            })
        };
        let tap_switch = |rt: &mut rune::Runtime<State>| {
            let rect = rt
                .elements()
                .into_iter()
                .find(|el| el.role == "switch" && el.label.as_deref() == Some("Daily check"))
                .unwrap_or_else(|| panic!("missing Daily check switch"))
                .rect;
            let x = rect[0] + rect[2] / 2.0;
            let y = rect[1] + rect[3] / 2.0;
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.2);
        };

        assert_eq!(
            switch_toggled(&rt),
            Some(rune::rune_a11y::Toggled::True),
            "switch should show saved daily_check=true even when Memory is off"
        );
        assert!(daily_tab_selected(&rt));

        tap_switch(&mut rt);
        assert!(!rt.state.config.features.daily_check);
        assert!(
            !sidenote::core::Config::load_in(root.path())
                .unwrap()
                .features
                .daily_check
        );
        assert_eq!(
            switch_toggled(&rt),
            Some(rune::rune_a11y::Toggled::False),
            "switch should show Off after toggling saved daily_check to false"
        );
        assert!(rt.find("daily-check-memory-notice").is_some());
        assert!(daily_tab_selected(&rt));

        tap_switch(&mut rt);
        assert!(rt.state.config.features.daily_check);
        assert!(
            sidenote::core::Config::load_in(root.path())
                .unwrap()
                .features
                .daily_check
        );
        assert_eq!(
            switch_toggled(&rt),
            Some(rune::rune_a11y::Toggled::True),
            "pressing again should restore saved daily_check=true and show On"
        );
        assert!(daily_tab_selected(&rt));
    }

    #[test]
    fn feature_search_respects_stable_and_dev_channels() {
        let state = State::new();
        let stable = index_for_channel(&state, Channel::Stable);
        let dev = index_for_channel(&state, Channel::Dev);
        for entries in [&stable, &dev] {
            for feat in GENERAL_FEATURES {
                let key = format!("feature-{}", feat.name());
                assert!(
                    entries
                        .iter()
                        .any(|e| e.key == key && e.page == Page::General)
                );
            }
            for feat in AppFeature::EXPERIMENTAL
                .into_iter()
                .filter(|f| !is_general_feature(*f))
            {
                let key = format!("feature-{}", feat.name());
                assert!(
                    entries
                        .iter()
                        .any(|e| e.key == key && e.page == Page::Experimental)
                );
            }
        }
        assert!(stable.iter().all(|e| e.key != "feature-Other devices"));
        assert!(
            dev.iter()
                .any(|e| e.key == "feature-Other devices" && e.page == Page::Sync)
        );
    }

    #[test]
    fn recording_four_tabs_show_their_settings_wide_and_narrow() {
        let fixture: Vec<Setting> = serde_json::from_str(include_str!(
            "../../../tools/ui-fixtures/settings-recording.json"
        ))
        .unwrap();
        for size in [(1320.0, 900.0), (390.0, 844.0)] {
            crate::test_paths::isolate();
            let mut state = State::new();
            state.open_hex();
            state.config.features.indic_engine = true;
            state.config.features.translation = true;
            state.hex.settings = fixture.clone();
            navigate(&mut state, Page::Hex, 0);
            let mut rt = settings_runtime(state, size);
            for (tab, keys) in [
                (
                    0,
                    [
                        "recorder-native-note",
                        "recorder-gguf-row",
                        "engine-notes-writer",
                        "hex-vocabulary",
                    ]
                    .as_slice(),
                ),
                (
                    1,
                    ["recorder-microphone-row", "recorder-system-audio-row"].as_slice(),
                ),
                (2, ["hs-meetings.auto_start"].as_slice()),
                (3, ["recorder-no-speech-row"].as_slice()),
            ] {
                rt.update(|s, _| navigate(s, Page::Hex, tab));
                rt.settle_all();
                rt.frame(0.0);
                assert_eq!(active(&rt.state), (Page::Hex, tab));
                for key in keys {
                    if *key == "hs-meetings.auto_start"
                        && !rt
                            .state
                            .hex
                            .settings
                            .iter()
                            .any(|st| st.key == "meetings.auto_start")
                    {
                        continue;
                    }
                    assert!(
                        rt.find(key).is_some(),
                        "missing {key} on tab {tab} at width {}",
                        size.0
                    );
                }
            }
        }
    }

    #[test]
    fn recording_mapping_is_reachable_and_searchable() {
        crate::test_paths::isolate();
        let fixture: Vec<Setting> = serde_json::from_str(include_str!(
            "../../../tools/ui-fixtures/settings-recording.json"
        ))
        .unwrap();
        let mut state = State::new();
        state.config.features.memory = true;
        state.config.features.daily_check = true;
        state.config.features.indic_engine = true;
        state.config.features.translation = true;
        state.hex.settings = fixture;
        let entries = index(&state);
        for (key, page, tab, query) in [
            ("engine-notes-writer", Page::Hex, 0, "notes writer"),
            ("recorder-gguf-row", Page::Hex, 0, "speech model"),
            ("recorder-native-note", Page::Hex, 0, "readiness"),
            ("spoken-languages", Page::Hex, 0, "languages"),
            ("hex-vocabulary", Page::Hex, 0, "vocabulary"),
            ("recorder-microphone-row", Page::Hex, 1, "microphone"),
            ("recorder-system-audio-row", Page::Hex, 1, "system audio"),
            ("recorder-no-speech-row", Page::Hex, 3, "no speech"),
            ("live-transcript-agents-row", Page::Hex, 3, "agent"),
            ("meeting-icon-capture-row", Page::Hex, 3, "screenshots"),
            ("label-speakers-row", Page::Hex, 3, "speaker"),
            ("label-speakers-row", Page::Hex, 3, "voices"),
            ("label-speakers-row", Page::Hex, 3, "who said"),
            ("notes-options", Page::Meetings, 0, "summary"),
            ("summary-template", Page::Meetings, 0, "template"),
            ("feature-Daily check", Page::Meetings, 1, "daily check"),
            ("knowledge-base", Page::Meetings, 1, "knowledge base"),
        ] {
            let dest = entries
                .iter()
                .find(|d| d.key == key)
                .unwrap_or_else(|| panic!("missing destination {key}"));
            assert_eq!((dest.page, dest.tab), (page, tab), "{key}");
            assert!(matches(dest, query), "{key} did not match {query}");
        }
    }

    #[test]
    fn helpers_sidebar_starts_on_agents_but_recording_restores_its_tab() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.open_hex();
        navigate(&mut state, Page::Hex, 1);
        let mut rt = settings_runtime(state, (1320.0, 900.0));
        let key = "settings-page-Models and agents";
        for keyboard in [false, true] {
            rt.update(|s, _| navigate(s, Page::Helpers, 1));
            settle_appearance(&mut rt);
            assert_eq!(active(&rt.state), (Page::Helpers, 1));
            tap_key(&mut rt, "settings-page-Recording");
            assert_eq!(active(&rt.state), (Page::Hex, 1));
            if keyboard {
                rt.update(|_, tx| tx.focus(key, true));
                rt.frame(0.0);
                rt.key(rune::Key::Enter.into());
            } else {
                tap_key(&mut rt, key);
            }
            settle_appearance(&mut rt);
            assert_eq!(active(&rt.state), (Page::Helpers, 0));
        }
    }

    #[test]
    fn helpers_links_back_and_search_keep_explicit_tabs() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.open_hex();
        navigate(&mut state, Page::Helpers, 0);
        let mut rt = settings_runtime(state, (1320.0, 900.0));
        rt.update(|_, tx| follow_link(tx, Page::Helpers, 1));
        settle_appearance(&mut rt);
        assert_eq!(active(&rt.state), (Page::Helpers, 1));
        rt.update(|_, tx| follow_link(tx, Page::General, 0));
        settle_appearance(&mut rt);
        assert_eq!(active(&rt.state), (Page::General, 0));
        for tab in [1, 0] {
            tap_key(&mut rt, "settings-back");
            settle_appearance(&mut rt);
            assert_eq!(active(&rt.state), (Page::Helpers, tab));
        }
        for (key, tab) in [("speech-models", 1), ("ask-agent-row", 0)] {
            let dest = index(&rt.state).into_iter().find(|d| d.key == key).unwrap();
            rt.update(|s, _| jump(s, dest));
            assert_eq!(active(&rt.state), (Page::Helpers, tab));
            assert_eq!(rt.state.hex.shell.highlighted.as_ref().unwrap().0, key);
        }
    }

    #[test]
    fn settings_entry_geometry_in_both_themes() {
        crate::test_paths::isolate();
        assert_eq!(crate::ui::theme::PAGE_TITLE, 26.0);
        for width in [360.0, 1320.0] {
            for mode in [ThemeMode::Light, ThemeMode::Dark] {
                let mut state = State::new();
                state.open_hex();
                state.theme_mode = mode;
                state.hex.settings = serde_json::from_str(include_str!(
                    "../../../tools/ui-fixtures/settings-recording.json"
                ))
                .unwrap();
                navigate(&mut state, Page::Hex, 1);
                let rt = settings_runtime(state, (width, 900.0));
                let elements = rt.elements();
                let [x, _, w, h] = element_rect(&elements, "settings-title");
                assert_eq!(h, 32.0);
                assert_eq!(w, (width - 32.0).min(700.0));
                assert!(x >= 0.0 && x + w <= width);
                for key in ["recorder-microphone-row", "recorder-system-audio-row"] {
                    let [left, _, row_w, row_h] = element_rect(&elements, key);
                    assert!(row_h >= 44.0, "{key}");
                    assert!(left >= x && left + row_w <= x + w, "{key}");
                }
            }
        }
    }

    #[test]
    fn old_saved_settings_tab_indices_open_safely() {
        crate::test_paths::isolate();
        for memory in [false, true] {
            let mut state = State::new();
            state.open_hex();
            state.config.features.memory = memory;
            state.config.features.daily_check = false;
            for (page, saved_tabs) in [
                (Page::Meetings, [0, 1, 2, 3, 99]),
                (Page::Hex, [0, 1, 2, 3, 99]),
            ] {
                for saved in saved_tabs {
                    state.hex.shell.last_tabs.insert(page.name().into(), saved);
                    navigate(&mut state, page, saved);
                    let (now_page, now_tab) = active(&state);
                    assert_eq!(now_page, page);
                    assert!(now_tab < page.tabs().len());
                    if page == Page::Meetings && !memory {
                        assert_eq!(now_tab, 0);
                    }
                }
            }
        }
    }

    #[test]
    fn vocabulary_and_languages_destinations_render_on_engine_tab() {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.config.features.indic_engine = true;
        state.open_hex();
        state.hex.section = Section::Vocabulary;
        assert_eq!(active(&state), (Page::Hex, 0));
        let mut rt = settings_runtime(state, (1320.0, 900.0));
        assert!(rt.find("hex-vocabulary").is_some());
        for key in ["hex-vocabulary", "spoken-languages"] {
            let dest = index(&rt.state)
                .into_iter()
                .find(|d| d.key == key)
                .unwrap_or_else(|| panic!("missing destination {key}"));
            assert_eq!((dest.page, dest.tab), (Page::Hex, 0), "{key}");
            rt.update(|s, _| jump(s, dest));
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(active(&rt.state), (Page::Hex, 0), "{key}");
            assert!(rt.find(key).is_some(), "missing rendered card {key}");
        }
    }

    #[test]
    fn settings_column_is_700_centred_and_fits_narrow_windows() {
        crate::test_paths::isolate();
        for (page, label) in [(Page::General, "short"), (Page::Hex, "long")] {
            for (dark, mode) in [(false, ThemeMode::Light), (true, ThemeMode::Dark)] {
                let mut state = State::new();
                super::super::super::models::scene(&mut state, "empty");
                state.theme_mode = mode;
                navigate(&mut state, page, 0);
                let mut rt = settings_runtime(state, (1280.0, 900.0));
                rt.set_system_dark(dark);
                settle_appearance(&mut rt);
                let elements = rt.elements();
                let pane = element_rect(&elements, "hex-pane");
                let top = element_rect(&elements, "hex-top");
                assert_eq!(top[2], 700.0 + 2.0 * 40.0, "{label} dark={dark}");
                let left_gap = top[0] - pane[0];
                let right_gap = (pane[0] + pane[2]) - (top[0] + top[2]);
                assert!(
                    (left_gap - right_gap).abs() <= 1.0,
                    "{label} dark={dark}: pane={pane:?} top={top:?}"
                );
                assert!(
                    top[0] >= pane[0] - 0.5 && top[0] + top[2] <= pane[0] + pane[2] + 0.5,
                    "{label} dark={dark}: pane={pane:?} top={top:?}"
                );
            }
            for size in [(1000.0, 900.0), (390.0, 844.0)] {
                let mut state = State::new();
                super::super::super::models::scene(&mut state, "empty");
                navigate(&mut state, page, 0);
                let rt = settings_runtime(state, size);
                let elements = rt.elements();
                let pane = element_rect(&elements, "hex-pane");
                let top = element_rect(&elements, "hex-top");
                assert!(
                    top[0] >= pane[0] - 0.5 && top[0] + top[2] <= pane[0] + pane[2] + 0.5,
                    "{label} {size:?}: pane={pane:?} top={top:?}"
                );
                assert!(
                    top[0] >= -0.5 && top[0] + top[2] <= size.0 + 0.5,
                    "{label} {size:?}: top={top:?}"
                );
                if size.0 >= DRAWER_AT {
                    assert_eq!(top[2], 700.0 + 2.0 * 40.0, "{label} {size:?}");
                } else {
                    assert_eq!(top[2], size.0, "{label} {size:?}");
                }
            }
        }
    }

    #[test]
    fn settings_saved_line_does_not_move_the_recorder_switch() {
        let overlaps = |a: [f32; 4], b: [f32; 4]| {
            a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
        };
        for (dark, mode) in [(false, ThemeMode::Light), (true, ThemeMode::Dark)] {
            for size in [(1280.0, 900.0), (390.0, 844.0)] {
                let _scoped = crate::test_paths::scoped();
                let root = tempfile::tempdir().unwrap();
                let mut state = State::new();
                state.store.root = root.path().to_path_buf();
                state.theme_mode = mode;
                state.open_hex();
                navigate(&mut state, Page::Hex, 3);
                state.hex.settings_status_pending = false;
                let initial = state.hex.recorder_discard_no_speech;
                let mut rt = settings_runtime(state, size);
                rt.set_system_dark(dark);
                settle_appearance(&mut rt);
                let before = element_rect(&rt.elements(), "recorder-no-speech-toggle");
                tap_key(&mut rt, "recorder-no-speech-toggle");
                rt.settle_all();
                rt.frame(0.0);
                assert_eq!(rt.state.hex.recorder_discard_no_speech, !initial);
                let elements = rt.elements();
                let saved = elements
                    .iter()
                    .find(|element| element.text.as_deref() == Some("Saved"))
                    .unwrap_or_else(|| panic!("missing Saved dark={dark} size={size:?}"));
                assert_eq!(saved.role, "status");
                assert!(
                    !overlaps(saved.rect, element_rect(&elements, "settings-title")),
                    "Saved overlaps title dark={dark} size={size:?}"
                );
                if size.0 < DRAWER_AT {
                    assert!(
                        !overlaps(saved.rect, element_rect(&elements, "settings-header-back")),
                        "Saved overlaps back dark={dark} size={size:?}"
                    );
                }
                let during = element_rect(&elements, "recorder-no-speech-toggle");
                assert_eq!(during, before, "moved on Saved dark={dark} size={size:?}");
                tap_key(&mut rt, "recorder-no-speech-toggle");
                rt.settle_all();
                rt.frame(0.0);
                assert_eq!(
                    rt.state.hex.recorder_discard_no_speech, initial,
                    "second click at the same spot missed dark={dark} size={size:?}"
                );
                rt.update(|s, _| s.hex.shell.saved = None);
                rt.settle_all();
                rt.frame(0.0);
                let after = element_rect(&rt.elements(), "recorder-no-speech-toggle");
                assert_eq!(
                    after, before,
                    "moved after Saved cleared dark={dark} size={size:?}"
                );
            }
        }
    }

    #[test]
    fn settings_recorder_save_error_does_not_move_the_switch() {
        let overlaps = |a: [f32; 4], b: [f32; 4]| {
            a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
        };
        for (dark, mode) in [(false, ThemeMode::Light), (true, ThemeMode::Dark)] {
            for size in [(1280.0, 900.0), (390.0, 844.0)] {
                let _scoped = crate::test_paths::scoped();
                let root = tempfile::tempdir().unwrap();
                std::fs::create_dir_all(root.path().join("local/ui.json")).unwrap();
                let mut state = State::new();
                state.store.root = root.path().to_path_buf();
                state.theme_mode = mode;
                state.open_hex();
                navigate(&mut state, Page::Hex, 3);
                state.hex.settings_status_pending = false;
                let mut rt = settings_runtime(state, size);
                rt.set_system_dark(dark);
                settle_appearance(&mut rt);
                let before = element_rect(&rt.elements(), "recorder-no-speech-toggle");
                tap_key(&mut rt, "recorder-no-speech-toggle");
                rt.settle_all();
                rt.frame(0.0);
                assert_eq!(
                    rt.state.feature_error.as_deref(),
                    Some("Could not save recorder settings. Try again.")
                );
                let elements = rt.elements();
                assert!(
                    elements.iter().any(|element| {
                        element.text.as_deref()
                            == Some("Could not save recorder settings. Try again.")
                            && element.role == "alert"
                    }),
                    "error alert missing dark={dark} size={size:?}"
                );
                let after = element_rect(&elements, "recorder-no-speech-toggle");
                assert_eq!(
                    after, before,
                    "moved on recorder error dark={dark} size={size:?}"
                );
                assert!(
                    !overlaps(after, element_rect(&elements, "settings-notices")),
                    "floating error covers switch dark={dark} size={size:?}"
                );
            }
        }
    }

    #[test]
    fn settings_recorder_last_control_scrolls_clear_of_error_on_narrow() {
        let overlaps = |a: [f32; 4], b: [f32; 4]| {
            a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
        };
        let _scoped = crate::test_paths::scoped();
        let mut state = State::new();
        state.open_hex();
        navigate(&mut state, Page::Hex, 3);
        state.hex.settings_status_pending = false;
        state.feature_error = Some("Could not save recorder settings. Try again.".into());
        let mut rt = settings_runtime(state, (390.0, 844.0));
        let scroll = element_rect(&rt.elements(), "hex-scroll");
        rt.wheel(scroll[0] + scroll[2] / 2.0, scroll[1] + 80.0, -5000.0);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let top = elements
            .iter()
            .find(|element| element.key.as_deref() == Some("hex-top"))
            .expect("missing hex-top");
        let inside = format!("{}/", top.path);
        let last = elements
            .iter()
            .filter(|element| element.focusable && element.path.starts_with(&inside))
            .max_by(|a, b| (a.rect[1] + a.rect[3]).total_cmp(&(b.rect[1] + b.rect[3])))
            .expect("missing control inside hex-top");
        let notices = element_rect(&elements, "settings-notices");
        assert!(
            !overlaps(last.rect, notices),
            "last control {:?} overlaps notices {notices:?}",
            last.rect
        );
    }

    #[test]
    fn settings_last_control_scrolls_clear_of_a_tall_notice_stack() {
        for size in [(1280.0, 900.0), (390.0, 844.0)] {
            let _scoped = crate::test_paths::scoped();
            let mut state = State::new();
            state.open_hex();
            navigate(&mut state, Page::Appearance, 0);
            state.hex.settings_status_pending = false;
            state.hex.settings_note = Some("Could not read the recorder settings.");
            state.feature_error = Some("Could not save. Try again. ".repeat(20));
            let mut rt = settings_runtime(state, size);
            let scroll = element_rect(&rt.elements(), "hex-scroll");
            rt.wheel(scroll[0] + scroll[2] / 2.0, scroll[1] + 80.0, -5000.0);
            rt.settle_all();
            rt.frame(0.0);
            let elements = rt.elements();
            let notices = element_rect(&elements, "settings-notices");
            assert!(notices[3] > 88.0, "{size:?}: {notices:?}");
            let top = elements
                .iter()
                .find(|element| element.key.as_deref() == Some("hex-top"))
                .expect("missing hex-top");
            let inside = format!("{}/", top.path);
            let last = elements
                .iter()
                .filter(|element| element.focusable && element.path.starts_with(&inside))
                .map(|element| element.rect[1] + element.rect[3])
                .max_by(f32::total_cmp)
                .expect("missing control inside hex-top");
            assert!(last <= notices[1], "{size:?}: {last} reaches {notices:?}");
        }
    }

    #[test]
    fn settings_prompt_fixed_parts_stay_clear_of_an_error() {
        let _scoped = crate::test_paths::scoped();
        let mut state = State::new();
        state.open_hex();
        navigate(&mut state, Page::Prompts, 0);
        super::super::super::prompt_library::scene(&mut state, "settings-prompts-edited");
        state.hex.settings_status_pending = false;
        state.feature_error = Some("Could not save. Try again.".into());
        let rt = settings_runtime(state, (1280.0, 900.0));
        let elements = rt.elements();
        let fixed = element_rect(&elements, "prompt-fixed");
        let notices = element_rect(&elements, "settings-notices");
        assert!(
            fixed[1] + fixed[3] <= notices[1],
            "fixed parts {fixed:?} reach under notices {notices:?}"
        );
    }

    #[test]
    fn settings_listener_check_does_not_move_the_page() {
        for size in [(1280.0, 900.0), (390.0, 844.0)] {
            let _scoped = crate::test_paths::scoped();
            let mut state = State::new();
            state.open_hex();
            navigate(&mut state, Page::General, 0);
            state.hex.settings_status_pending = false;
            let mut rt = settings_runtime(state, size);
            let before_title = element_rect(&rt.elements(), "settings-title");
            let before_top = element_rect(&rt.elements(), "hex-top");
            let before_elements = rt.elements();
            let top_path = before_elements
                .iter()
                .find(|element| element.key.as_deref() == Some("hex-top"))
                .expect("missing hex-top")
                .path
                .clone();
            let inside = format!("{top_path}/");
            let first_before = before_elements
                .iter()
                .find(|element| element.focusable && element.path.starts_with(&inside))
                .expect("missing control inside hex-top")
                .rect;
            rt.update(|s, _| s.hex.settings_status_pending = true);
            rt.settle_all();
            rt.frame(0.0);
            assert!(rt.find("settings-hex-check").is_some());
            let elements = rt.elements();
            assert_eq!(
                element_rect(&elements, "settings-title"),
                before_title,
                "{size:?}"
            );
            let after_top = element_rect(&elements, "hex-top");
            assert_eq!(&after_top[..3], &before_top[..3], "{size:?}");
            let first_after = elements
                .iter()
                .find(|element| element.focusable && element.path.starts_with(&inside))
                .expect("missing control inside hex-top")
                .rect;
            assert_eq!(first_after, first_before, "{size:?}");
        }
    }

    #[test]
    fn settings_sidebar_follows_sidebar_width_setting() {
        for wanted in [180_u16, 204, 260] {
            for dark in [false, true] {
                crate::test_paths::isolate();
                let mut state = State::new();
                state.sidebar_width = wanted;
                state.theme_mode = if dark {
                    sidenote::core::ThemeMode::Dark
                } else {
                    sidenote::core::ThemeMode::Light
                };
                state.open_hex();
                navigate(&mut state, Page::Meetings, 0);
                let rt = settings_runtime(state, (1280.0, 900.0));
                let elements = rt.elements();
                let sidebar_rect = element_rect(&elements, "settings-sidebar");
                assert_eq!(
                    sidebar_rect[2],
                    f32::from(wanted),
                    "wanted={wanted} dark={dark}: {sidebar_rect:?}"
                );
            }
        }
    }
}
