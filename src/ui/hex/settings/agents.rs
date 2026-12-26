//! Models and agents page: one status list for supported agents, followed by assignments.
use super::{Kit, card, highlight, setting_row};
use crate::ui::{
    State, ai_notes, ask_settings, cards, icons,
    kit::tokens::{Radius, Space},
    roles,
    theme::Palette,
    widgets::{self, ButtonRole, row_action},
};
use rune::{Color, El, col, row};
use sidenote::core::{ask_options, notes::Helper, provider::local_models::Endpoint};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AgentStatus {
    Ready,
    Installed,
    NotSignedIn,
    CheckFailed,
    NotInstalled,
    NotSetUp,
    NotReachable,
    NoModels,
    Checking,
}

impl AgentStatus {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::Installed => "Installed",
            Self::NotSignedIn => "Not signed in",
            Self::CheckFailed => "Check failed",
            Self::NotInstalled => "Not installed",
            Self::NotSetUp => "Not set up",
            Self::NotReachable => "Not reachable",
            Self::NoModels => "No models",
            Self::Checking => "Checking",
        }
    }

    fn color(self, p: Palette) -> Color {
        match self {
            Self::Ready => p.link.unwrap_or(p.ok),
            Self::NotSignedIn | Self::CheckFailed | Self::NoModels => p.warn,
            Self::NotInstalled | Self::NotSetUp | Self::NotReachable => p.faint,
            Self::Installed | Self::Checking => p.soft,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AgentRow {
    id: &'static str,
    key: String,
    name: &'static str,
    icon_id: &'static str,
    detail: String,
    status: AgentStatus,
    is_default: bool,
    helper_index: Option<usize>,
    found: bool,
    offered: bool,
    selected_for_notes: bool,
}

fn default_agent_name(s: &State) -> Option<&'static str> {
    let conn = &s.ask_settings.connection.settings;
    if conn.enabled {
        return Endpoint::local(&conn.base_url).map(|_| "On this PC");
    }
    let name = s.runner.as_deref()?;
    s.runners
        .iter()
        .find(|r| r.name == name)
        .map(ask_options::agent_name)
}

fn cli_agent_row(
    s: &State,
    index: usize,
    helper: Helper,
    default_name: Option<&str>,
    summary_selected: Option<Helper>,
) -> AgentRow {
    let name = helper.name();
    let offered = helper.offered();
    let found = s.ai_notes.found.contains(&(helper, true))
        || s.runners
            .iter()
            .any(|r| ask_options::agent_name(r) == name && s.runner_found.contains(&r.name));
    let sample = s.ai_notes.test_results.get(&index).map(String::as_str);
    let checking = s.ask_settings.runner_refresh.pending()
        || (s.ai_notes.testing == Some(index) && s.ai_notes.pending.is_some());
    let (status, detail) = if checking {
        (AgentStatus::Checking, "Checking availability.".to_string())
    } else if !found {
        let msg = if offered {
            "Not found on this PC."
        } else {
            "Not found on this PC. Answers Ask only."
        };
        (AgentStatus::NotInstalled, msg.to_string())
    } else if let Some(text) = sample {
        if text.starts_with("Worked in ") {
            (
                AgentStatus::Ready,
                "Detected on this PC. Sample check passed.".to_string(),
            )
        } else if text.to_ascii_lowercase().contains("sign in") {
            (AgentStatus::NotSignedIn, text.to_string())
        } else {
            (AgentStatus::CheckFailed, text.to_string())
        }
    } else if offered {
        (
            AgentStatus::Installed,
            "Detected on this PC. Sign-in has not been checked.".to_string(),
        )
    } else {
        (
            AgentStatus::Installed,
            "Detected on this PC. Answers Ask only.".to_string(),
        )
    };
    let icon_id = match helper {
        Helper::Claude => "claude",
        Helper::Codex => "codex",
        Helper::OpenCode => "opencode",
    };
    AgentRow {
        id: icon_id,
        key: format!("notes-helper-{index}"),
        name,
        icon_id,
        detail,
        status,
        is_default: default_name == Some(name),
        helper_index: Some(index),
        found,
        offered,
        selected_for_notes: summary_selected == Some(helper),
    }
}

fn local_agent_row(s: &State, default_name: Option<&str>) -> AgentRow {
    let conn = &s.ask_settings.connection.settings;
    let is_local = Endpoint::local(&conn.base_url).is_some();
    let model = conn.model.trim();
    let (status, detail) = if !is_local {
        (
            AgentStatus::NotSetUp,
            "No local endpoint configured.".to_string(),
        )
    } else {
        match ask_settings::local_picker::agent_detail(s) {
            "checking\u{2026}" => (AgentStatus::Checking, "Checking local service.".to_string()),
            "service found" => {
                let text = if model.is_empty() {
                    "Local service found.".to_string()
                } else {
                    format!("{model} \u{b7} Local service found.")
                };
                (AgentStatus::Ready, text)
            }
            "no models" => (
                AgentStatus::NoModels,
                "Local service found, no models loaded.".to_string(),
            ),
            _ => {
                let text = if model.is_empty() {
                    "Local service offline or not checked.".to_string()
                } else {
                    format!("{model} \u{b7} Local service offline or not checked.")
                };
                (AgentStatus::NotReachable, text)
            }
        }
    };
    AgentRow {
        id: "local",
        key: "agent-local-row".into(),
        name: "On this PC",
        icon_id: "local",
        detail,
        status,
        is_default: default_name == Some("On this PC"),
        helper_index: None,
        found: status == AgentStatus::Ready,
        offered: false,
        selected_for_notes: false,
    }
}

fn agent_rows(s: &State) -> Vec<AgentRow> {
    let default_name = default_agent_name(s);
    let summary_selected = s
        .ai_notes
        .settings
        .as_ref()
        .and_then(ai_notes::summary_agent);
    let mut rows: Vec<AgentRow> = ai_notes::HELPERS
        .into_iter()
        .enumerate()
        .map(|(index, helper)| cli_agent_row(s, index, helper, default_name, summary_selected))
        .collect();
    rows.push(local_agent_row(s, default_name));
    rows
}

fn status_badge(item: &AgentRow, p: Palette) -> El {
    let color = item.status.color(p);
    let (dot, label) = if item.status == AgentStatus::Ready {
        (Space::X7, roles::SMALL.bold())
    } else {
        (Space::X6, roles::SMALL.medium())
    };
    row()
        .items_center()
        .gap(Space::X6)
        .child(col().w(dot).h(dot).radius(Radius::PILL).fill(color))
        .child(label.line(item.status.label(), color))
        .key(format!("agent-status-{}", item.id))
}

fn agent_actions(s: &State, item: &AgentRow, p: Palette) -> Option<El> {
    let mut bar = row().flex_wrap().items_center().gap(Space::X8);
    let mut any = false;
    if let Some(index) = item.helper_index {
        let helper = ai_notes::HELPERS[index];
        if item.offered && !item.found {
            bar = bar
                .child(
                    row_action("Set up", "notes-install-page", p)
                        .on_press(|s: &mut State| s.open_notes_install_page()),
                )
                .child(
                    row_action("Check again", &format!("notes-check-{index}"), p)
                        .on_press(|s: &mut State| s.refresh_ai_notes()),
                );
            any = true;
        } else if item.found && item.offered {
            if item.status == AgentStatus::NotSignedIn {
                let command = if helper == Helper::Codex {
                    "codex"
                } else {
                    "claude"
                };
                bar = bar
                    .child(
                        row_action(
                            format!("Copy sign-in: {command}"),
                            &format!("notes-copy-command-{index}"),
                            p,
                        )
                        .on_press(move |_: &mut State, tx: &mut rune::Tx| tx.copy(command)),
                    )
                    .child(
                        row_action("Retry", &format!("notes-test-{index}"), p)
                            .disabled(s.ai_notes.pending.is_some())
                            .on_press(move |s: &mut State| s.test_helper(index)),
                    );
            } else if item.status == AgentStatus::CheckFailed {
                bar = bar.child(
                    row_action("Retry", &format!("notes-test-{index}"), p)
                        .disabled(s.ai_notes.pending.is_some())
                        .on_press(move |s: &mut State| s.test_helper(index)),
                );
            }
            if item.selected_for_notes {
                bar = bar.child(
                    roles::META
                        .line("Used for summaries", p.ok)
                        .key(format!("notes-use-{index}")),
                );
                any = true;
            } else {
                bar = bar.child(
                    row_action("Use for summaries", &format!("notes-use-{index}"), p)
                        .on_press(move |s: &mut State| s.choose_notes_helper(index)),
                );
                any = true;
            }
        }
    } else {
        bar = bar.child(
            row_action("Connection settings", "agent-local-settings", p)
                .on_press(|s: &mut State| crate::ui::scene_scroll(s, "ask-connection")),
        );
        any = true;
    }
    any.then_some(bar.pl(Space::X16).pr(Space::X16).pb(Space::X10))
}

fn switch_confirm_bar(index: usize, p: Palette) -> El {
    col()
        .w_full()
        .gap(Space::X8)
        .px(Space::X16)
        .pb(Space::X12)
        .child(roles::SMALL.wrap(ai_notes::SWITCH_CONFIRM, p.warn))
        .child(
            row()
                .flex_wrap()
                .gap(Space::X8)
                .child(
                    widgets::button(
                        "Switch to built-in meeting summaries",
                        "notes-confirm-switch",
                        ButtonRole::Secondary,
                        p,
                    )
                    .on_press(move |s: &mut State| s.choose_notes_helper(index)),
                )
                .child(
                    widgets::button(
                        "Keep scripts",
                        "notes-cancel-switch",
                        ButtonRole::Secondary,
                        p,
                    )
                    .on_press(|s: &mut State| s.ai_notes.switch_confirm = None),
                ),
        )
}

fn agents_group(s: &State, p: Palette) -> El {
    let mut list = col().w_full();
    let mut rows = agent_rows(s);
    rows.sort_by_key(|item| item.id == "opencode");
    for item in rows {
        let mut title = row()
            .items_center()
            .flex_wrap()
            .gap(Space::X6)
            .child(cards::settings_title(item.name, p));
        if item.is_default {
            title = title.child(
                roles::Role {
                    size: 11.0,
                    ..roles::SMALL.medium()
                }
                .line("Default", p.button_ink)
                .h(Space::X18)
                .px(Space::X7)
                .radius(Space::X9)
                .fill(p.button_fill)
                .key(format!("agent-default-{}", item.id)),
            );
        }
        let copy =
            cards::settings_copy_with_title(title).child(roles::META.wrap(&item.detail, p.soft));
        let main = cards::settings_row(true)
            .key(item.key.clone())
            .fill(highlight(s, &item.key, p))
            .child(cards::icon_tile(icons::provider_mark(item.icon_id), p))
            .child(copy)
            .child(status_badge(&item, p));
        list = list.child(main);
        if let Some(actions) = agent_actions(s, &item, p) {
            list = list.child(actions);
        }
        if let Some(index) = item.helper_index
            && s.ai_notes.switch_confirm == Some(ai_notes::HELPERS[index])
        {
            list = list.child(switch_confirm_bar(index, p));
        }
    }
    card("Agents", list, p).key(ai_notes::AGENT_LIST)
}

fn meeting_notes_row(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let (label, detail, action) = match &s.ai_notes.settings {
        None => (
            "Not loaded",
            "Reload agent status to check meeting summary settings.",
            row_action("Reload agent status", "ai-notes-reload", p)
                .on_press(|s: &mut State| s.refresh_ai_notes()),
        ),
        Some(settings) => {
            if let Some(helper) = ai_notes::summary_agent(settings) {
                let options: Vec<_> = ai_notes::HELPERS
                    .into_iter()
                    .filter(|h| h.offered() && s.ai_notes.found.contains(&(*h, true)))
                    .map(|h| h.name())
                    .collect();
                let select = super::work_select(
                    s,
                    "summary-agent",
                    "Meeting notes",
                    &options,
                    Some(helper.name()),
                )
                .disabled(options.is_empty() || s.ai_notes.pending.is_some())
                .on_choose(|s: &mut State, value: &str, _| {
                    s.hex.select_open = None;
                    if let Some(index) = ai_notes::HELPERS.iter().position(|h| h.name() == value) {
                        s.choose_notes_helper(index);
                    }
                });
                (
                    helper.name(),
                    "Summaries, tasks and memory after each meeting",
                    super::fit_select(s, select, k, p, layer),
                )
            } else if settings.engine == "scripts" && settings.script.is_some() {
                (
                    "Your scripts",
                    "Your configured script writes meeting summaries.",
                    roles::CONTROL.line("Your scripts", p.soft),
                )
            } else {
                (
                    "Off",
                    "Choose an agent above to write meeting summaries.",
                    roles::CONTROL.line("Off", p.soft),
                )
            }
        }
    };
    setting_row(
        s,
        "ai-notes-settings",
        "Meeting notes",
        detail,
        action,
        true,
        p,
    )
    .label(format!("Meeting notes: {label}"))
}

fn assignments_group(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    let notes = meeting_notes_row(s, k, p, layer);
    let mut body = ask_settings::assignment_rows(s, k, p, layer, notes);
    if let Some(model_row) = ai_notes::summary_model_row(s, k, p, layer) {
        body = body.child(model_row);
    }
    card("Which agent does what", body, p)
}

/// Renders the Models and agents settings tab.
pub(super) fn view(s: &State, k: &Kit, p: Palette, layer: &mut Vec<El>) -> El {
    col()
        .w_full()
        .min_w(Space::X0)
        .children(ai_notes::setup_card(s, p))
        .child(ai_notes::summary_banners(s, p))
        .child(agents_group(s, p))
        .child(assignments_group(s, k, p, layer))
        .children(
            s.config
                .features
                .annotations
                .then(|| crate::ui::annotations::agents_section(s, k, p, layer)),
        )
        .child(crate::ui::cloud_ask::section(s, k, p, layer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::hex::settings::{Page, app_index, matches, navigate};
    use rune::rune_a11y::Role;
    use sidenote::core::{UiPrefs, notes::NotesSettings};

    fn state_with_agents() -> State {
        crate::test_paths::isolate();
        let mut s = State::new();
        s.runner = Some("Claude".into());
        s.runners = vec![
            sidenote::core::Runner {
                name: "Claude".into(),
                program: "claude".into(),
                args: vec![],
                stdin: true,
                tools: true,
                model: None,
            },
            sidenote::core::Runner {
                name: "Codex".into(),
                program: "codex".into(),
                args: vec![],
                stdin: true,
                tools: true,
                model: None,
            },
            sidenote::core::Runner {
                name: "OpenCode".into(),
                program: "opencode".into(),
                args: vec![],
                stdin: true,
                tools: true,
                model: None,
            },
        ];
        s.runner_found = ["Claude".into()].into();
        s.ai_notes.found = vec![(Helper::Claude, true)];
        s.ai_notes.settings = Some(NotesSettings {
            engine: "app".into(),
            helper: Some(Helper::Claude),
            enabled_at_ms: Some(1),
            ..NotesSettings::default()
        });
        s
    }

    fn fixture<const DARK: bool>(s: &State, _: &mut rune::Cx<State>) -> El {
        let p = crate::ui::theme::palette(DARK);
        let k = crate::ui::theme::kit(&p);
        let mut layer = Vec::new();
        let body = view(s, &k, p, &mut layer);
        col().w_full().child(body).children(layer)
    }

    fn mount(s: State, width: f32, dark: bool) -> rune::Runtime<State> {
        let mut rt = rune::Runtime::new(
            s,
            if dark {
                fixture::<true>
            } else {
                fixture::<false>
            },
            (width, 960.0),
            rune::Env::default(),
        );
        rt.frame(0.0);
        rt
    }

    fn has_text(rt: &rune::Runtime<State>, needle: &str) -> bool {
        rt.elements()
            .iter()
            .any(|el| el.text.as_deref().is_some_and(|t| t.contains(needle)))
    }

    #[test]
    fn framed_agents_and_assignments_come_first() {
        for dark in [false, true] {
            let rt = mount(state_with_agents(), 1280.0, dark);
            let y = |key: &str| rt.presented(key).expect(key).0[1];
            assert!(y("agent-local-row") < y("notes-helper-2"));
            assert!(y("ask-agent-row") < y("ai-notes-settings"));
            assert!(y("ai-notes-settings") < y("ask-model-row"));
            assert!(rt.presented("summary-agent-trigger").is_some());
            for copy in [
                "Questions in the Ask bar and chats",
                "Summaries, tasks and memory after each meeting",
            ] {
                assert!(
                    rt.elements()
                        .iter()
                        .any(|el| el.text.as_deref() == Some(copy))
                );
            }
        }
    }

    #[test]
    fn each_agent_status_shows_expected_words() {
        let mut s = state_with_agents();
        s.ai_notes.found = ai_notes::HELPERS.map(|helper| (helper, true)).to_vec();

        let rows = agent_rows(&s);
        assert_eq!(rows[0].status, AgentStatus::Installed);
        assert_eq!(rows[0].status.label(), "Installed");
        assert_eq!(rows[2].status, AgentStatus::Installed);
        assert_eq!(rows[3].status, AgentStatus::NotReachable);
        assert_eq!(rows[3].status.label(), "Not reachable");

        s.ai_notes
            .test_results
            .insert(0, "Worked in 2 s. Only fixed sample text was sent.".into());
        s.ai_notes.test_results.insert(
            1,
            "The sample failed. Claude Code did not answer. Open a terminal, type claude, sign in, then press Send a sample.".into(),
        );
        let rows = agent_rows(&s);
        assert_eq!(rows[0].status, AgentStatus::Ready);
        assert_eq!(rows[0].status.label(), "Ready");
        assert_eq!(rows[1].status, AgentStatus::NotSignedIn);
        assert_eq!(rows[1].status.label(), "Not signed in");
        assert_eq!(rows[2].status, AgentStatus::Installed);

        let rt = mount(s, 1280.0, false);
        for word in ["Ready", "Not signed in", "Installed", "Not reachable"] {
            assert!(has_text(&rt, word), "missing status word {word}");
        }
        assert!(rt.find("notes-copy-command-1").is_some());
        assert!(rt.find("notes-test-1").is_some());

        let mut s = state_with_agents();
        s.ai_notes.test_results.insert(
            0,
            "Claude Code replied, but Sidenote could not read the sample.".into(),
        );
        s.ai_notes.testing = Some(1);
        s.ai_notes.pending = Some("Testing fixed sample text...");
        s.ask_settings.connection.settings.base_url = "https://openrouter.ai/api/v1".into();
        let rows = agent_rows(&s);
        assert_eq!(rows[0].status, AgentStatus::CheckFailed);
        assert_eq!(rows[0].status.label(), "Check failed");
        assert_eq!(rows[1].status, AgentStatus::Checking);
        assert_eq!(rows[1].status.label(), "Checking");
        assert_eq!(rows[2].status, AgentStatus::NotInstalled);
        assert_eq!(rows[2].status.label(), "Not installed");
        assert_eq!(rows[3].status, AgentStatus::NotSetUp);
        assert_eq!(rows[3].status.label(), "Not set up");

        let rt = mount(s, 1280.0, false);
        for word in [
            "Check failed",
            "Checking",
            "Not installed",
            "Not set up",
            "Claude Code replied, but Sidenote could not read the sample.",
        ] {
            assert!(has_text(&rt, word), "missing status word {word}");
        }
        assert!(rt.find("notes-copy-command-0").is_none());
        assert!(rt.find("notes-test-0").is_some());
    }

    #[test]
    fn local_agent_status_matches_endpoint_and_probe_detail() {
        let mut s = state_with_agents();
        s.ask_settings.connection.settings.base_url = "https://openrouter.ai/api/v1".into();
        assert_eq!(local_agent_row(&s, None).status, AgentStatus::NotSetUp);

        s.ask_settings.connection.settings.base_url = sidenote::core::provider::LOCAL_URL.into();
        assert_eq!(local_agent_row(&s, None).status, AgentStatus::NotReachable);
    }

    #[test]
    fn default_and_status_badges_fit_in_both_themes() {
        for width in [1320.0, 360.0] {
            for dark in [false, true] {
                let p = crate::ui::theme::palette(dark);
                let mut s = state_with_agents();
                s.app_w.set(width);
                s.runner = None;
                let mut rt = mount(s, width, dark);
                assert!(!rt.elements().iter().filter(|e| !e.exiting).any(|e| {
                    e.key
                        .as_deref()
                        .is_some_and(|k| k.starts_with("agent-default-"))
                }));
                rt.state.runner = Some("Claude".into());
                rt.state
                    .ai_notes
                    .test_results
                    .insert(0, "Worked in 2 s.".into());
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                let elements: Vec<_> = rt.elements().into_iter().filter(|e| !e.exiting).collect();
                let keyed = |key: &str| {
                    elements
                        .iter()
                        .find(|e| e.key.as_deref() == Some(key))
                        .unwrap()
                };
                let badge = keyed("agent-default-claude");
                assert_eq!(badge.rect[3], 18.0);
                assert_eq!(badge.radius, 9.0);
                assert_eq!(badge.fill, p.button_fill);
                assert_eq!(badge.text_color, Some(p.button_ink));
                for (key, label, size, color) in [
                    ("agent-status-claude", "Ready", 7.0, p.link.unwrap_or(p.ok)),
                    ("agent-status-codex", "Not installed", 6.0, p.faint),
                ] {
                    let status = keyed(key);
                    let prefix = format!("{}/", status.path);
                    let mut children = elements.iter().filter(|e| e.path.starts_with(&prefix));
                    let dot = children.next().unwrap();
                    let text = children.next().unwrap();
                    assert_eq!(&dot.rect[2..], &[size, size]);
                    assert_eq!(dot.fill, color);
                    assert_eq!(text.text.as_deref(), Some(label));
                    assert_eq!(text.text_color, Some(color));
                    assert_eq!(text.rect[0] - dot.rect[0] - size, 6.0);
                    let [x, y, w, h] = badge.rect;
                    let [sx, sy, sw, sh] = status.rect;
                    assert!(sx + sw <= width + 1.0);
                    assert!(x + w <= sx || sx + sw <= x || y + h <= sy || sy + sh <= y);
                }
            }
        }
    }

    #[test]
    fn default_tag_follows_saved_choice_and_never_invents_version_or_plan() {
        let rt = mount(state_with_agents(), 1280.0, false);
        assert!(rt.find("agent-default-claude").is_some());
        assert!(rt.find("agent-default-codex").is_none());
        assert!(rt.find("agent-default-local").is_none());

        for invented in ["2.4", "0.9", "Claude plan", "ChatGPT", "Qwen 3 8B"] {
            assert!(!has_text(&rt, invented), "invented text shown: {invented}");
        }

        let mut s = state_with_agents();
        s.runner = Some("Codex".into());
        let rt = mount(s, 1280.0, true);
        assert!(rt.find("agent-default-claude").is_none());
        assert!(rt.find("agent-default-codex").is_some());

        let mut s = state_with_agents();
        s.runner = None;
        let rt = mount(s, 1280.0, false);
        assert!(rt.find("agent-default-claude").is_none());
        assert!(rt.find("agent-default-codex").is_none());
        assert!(rt.find("agent-default-opencode").is_none());
        assert!(rt.find("agent-default-local").is_none());
    }

    #[test]
    fn moved_controls_save_to_same_fields() {
        let mut s = state_with_agents();
        let root = tempfile::tempdir().unwrap();
        s.store.root = root.path().to_path_buf();
        s.ask_settings.chat = sidenote::core::ask_options::Thinking::High;
        s.ask_settings.meeting = sidenote::core::ask_options::Thinking::Medium;
        s.ask_settings
            .models
            .insert("Claude".into(), "test-model".into());
        s.save_ask_preferences();

        let prefs = UiPrefs::load(root.path());
        assert_eq!(
            prefs.ask_chat_thinking,
            sidenote::core::ask_options::Thinking::High
        );
        assert_eq!(
            prefs.ask_meeting_thinking,
            sidenote::core::ask_options::Thinking::Medium
        );
        assert_eq!(
            prefs.ask_models.get("Claude").map(String::as_str),
            Some("test-model")
        );
    }

    #[test]
    fn search_entries_land_on_every_helpers_row() {
        let entries = app_index();
        let expected = [
            ("ai-notes-settings", "Models and agents"),
            ("ask-agent-row", "Ask agent"),
            ("ask-model-row", "Ask model"),
            ("ask-meeting-agent-row", "Agent during meetings"),
            ("ask-meeting-thinking-row", "Thinking during meetings"),
            ("ask-chat-thinking-row", "Thinking in chats"),
            ("notes-model-0", "Summary model"),
            ("annotation-agent-row", "Annotation agent"),
            ("annotation-model-row", "Annotation model"),
        ];
        let mut s = state_with_agents();
        s.config.features.annotations = true;
        let rt = mount(s, 1280.0, false);
        for (key, query) in expected {
            let dest = entries
                .iter()
                .find(|d| d.key == key)
                .unwrap_or_else(|| panic!("missing search entry {key}"));
            assert!(matches(dest, query), "{key} did not match {query}");
            assert_eq!((dest.page, dest.tab), (Page::Helpers, 0));
            assert!(rt.find(key).is_some(), "missing rendered row {key}");
        }
    }

    #[test]
    fn fits_390_and_1280_wide_without_horizontal_overflow() {
        for width in [390.0_f32, 1280.0_f32] {
            for dark in [false, true] {
                let mut s = state_with_agents();
                s.config.features.annotations = true;
                s.app_w.set(width);
                let rt = mount(s, width, dark);
                for el in rt.elements() {
                    if el.visible[2] > 0.0 && el.visible[3] > 0.0 {
                        assert!(
                            el.rect[0] + el.rect[2] <= width + 1.0,
                            "overflow at width {width}, dark {dark}: key={:?} rect={:?}",
                            el.key,
                            el.rect
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn keyboard_tab_enter_and_space_reach_actions() {
        let mut s = state_with_agents();
        navigate(&mut s, Page::Helpers, 0);
        let mut rt = mount(s, 1280.0, false);
        let tree = rt.accessibility_tree();
        let buttons: Vec<_> = tree
            .nodes
            .iter()
            .map(|(_, node)| node)
            .filter(|node| node.role() == Role::Button && !node.is_disabled())
            .collect();
        assert!(
            !buttons.is_empty(),
            "expected focusable buttons on Models and agents"
        );
        for key in [
            "notes-install-page",
            "notes-check-1",
            "agent-local-settings",
        ] {
            assert!(
                rt.find(key).is_some(),
                "expected keyboard-reachable action {key}"
            );
        }
        rt.update(|_, tx| tx.focus("agent-local-settings", true));
        rt.frame(0.05);
        rt.key(rune::Key::Enter.into());
        rt.frame(0.05);
        assert_eq!(
            rt.state.pending_scroll.as_ref().map(|s| s.key.as_str()),
            Some("ask-connection")
        );
        rt.update(|s, tx| {
            s.pending_scroll = None;
            tx.focus("notes-install-page", true);
        });
        rt.frame(0.05);
        rt.key(rune::KeyEvent {
            key: rune::Key::Tab,
            mods: rune::Mods::default(),
        });
        rt.frame(0.05);
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.focused && el.key.as_deref() == Some("notes-check-1")),
            "Tab should move focus from Set up to Check again"
        );
        rt.update(|_, tx| tx.focus("agent-local-settings", true));
        rt.frame(0.05);
        rt.key(rune::Key::Text(" ".into()).into());
        rt.frame(0.05);
        assert_eq!(
            rt.state.pending_scroll.as_ref().map(|s| s.key.as_str()),
            Some("ask-connection")
        );
    }
}
