//! Settings > People: team domains, unsure confirmation, and waiting count.
use super::{Kit, Switch, TextInput, card, row_control, row_field_kit, setting_row};
use crate::ui::{
    State,
    kit::{
        line_input::LineInput,
        tokens::{Radius, Size, Space},
    },
    roles,
    theme::Palette,
    widgets::{ButtonRole, button, row_action},
};
use rune::{El, TextEdit, col, row};
use sidenote::core::{self, Config};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct PeopleUi {
    pub(super) editing: bool,
    pub(super) domain_input: TextEdit,
    pub(super) error: Option<String>,
}

fn save_config(
    s: &mut State,
    mutate: impl FnOnce(&mut Config) -> Result<(), String>,
) -> Result<(), String> {
    s.hex.shell.saved = None;
    let mut config = Config::load_in(&s.store.root)
        .map_err(|_| "Could not load settings. Try again.".to_owned())?;
    mutate(&mut config)?;
    config
        .save(&s.store.root)
        .map_err(|_| "Could not save People settings. Try again.".to_owned())?;
    s.config = config;
    s.hex.shell.saved = Some(Instant::now() + Duration::from_secs(2));
    Ok(())
}

pub(super) fn add_domain(s: &mut State) {
    let raw = s.hex.shell.people.domain_input.text.clone();
    let result = save_config(s, |config| {
        let mut added = false;
        for part in raw.split(',').map(str::trim).filter(|d| !d.is_empty()) {
            core::orgs::normalize_domain(part)
                .map_err(|_| crate::ui::companies::invalid_domain_message(part))?;
            core::people::add_team_domain(&mut config.team_domains, part)?;
            added = true;
        }
        if !added {
            core::people::add_team_domain(&mut config.team_domains, &raw)?;
        }
        Ok(())
    });
    if result.is_ok() {
        s.hex.shell.people.domain_input = TextEdit::default();
    }
    s.hex.shell.people.error = result.err();
}

pub(super) fn remove_domain(s: &mut State, domain: &str) {
    let result = save_config(s, |config| {
        core::people::remove_team_domain(&mut config.team_domains, domain);
        Ok(())
    });
    s.hex.shell.people.error = result.err();
}

pub(super) fn toggle_ask_when_unsure(s: &mut State) {
    let next = !s.config.ask_when_unsure;
    let result = save_config(s, |config| {
        config.ask_when_unsure = next;
        Ok(())
    });
    s.hex.shell.people.error = result.err();
}

fn domains_summary(domains: &[String]) -> String {
    if domains.is_empty() {
        "No domains added yet".into()
    } else {
        domains.join(", ")
    }
}

fn domain_editor(s: &State, k: &Kit, p: Palette) -> El {
    let mut chips = row().w_full().flex_wrap().gap(Space::X6);
    for domain in &s.config.team_domains {
        let remove = domain.clone();
        chips = chips.child(
            row()
                .key(format!("people-domain-chip-{domain}"))
                .items_center()
                .gap(Space::X6)
                .px(Space::X8)
                .py(Space::X4)
                .radius(crate::ui::kit::tokens::corner(Radius::ROW))
                .fill(p.chip)
                .child(roles::SMALL.line(domain.as_str(), p.ink))
                .child(
                    row_action("Remove", &format!("people-domain-remove-{domain}"), p)
                        .label(format!("Remove {domain}"))
                        .on_press(move |s: &mut State| remove_domain(s, &remove)),
                ),
        );
    }
    let input = TextInput::new(&s.hex.shell.people.domain_input)
        .height(Size::CONTROL)
        .label("Add team domain")
        .placeholder("northwind.example")
        .on_list_edit(|s: &mut State| &mut s.hex.shell.people.domain_input)
        .on_submit(|s: &mut State, _| add_domain(s))
        .build(&row_field_kit(k, p))
        .key("people-domain-input")
        .grow(1.0)
        .min_w(Size::SEARCH_W);
    let add = button("Add", "people-domain-add", ButtonRole::Secondary, p)
        .on_press(|s: &mut State| add_domain(s));
    let mut editor = col()
        .key("people-domain-editor")
        .w_full()
        .min_w(Space::X0)
        .gap(Space::X8)
        .px(Space::X16)
        .pb(Space::X12);
    if !s.config.team_domains.is_empty() {
        editor = editor.child(chips);
    }
    editor.child(
        row()
            .w_full()
            .min_w(Space::X0)
            .flex_wrap()
            .items_center()
            .gap(Space::X8)
            .child(input)
            .child(add),
    )
}

pub(super) fn view(s: &State, k: &Kit, p: Palette) -> El {
    let summary = domains_summary(&s.config.team_domains);
    let edit_label = if s.hex.shell.people.editing {
        "Done"
    } else {
        "Edit"
    };
    let edit_button = button(edit_label, "people-domains-edit", ButtonRole::Ghost, p).on_press(
        |s: &mut State| {
            s.hex.shell.people.editing = !s.hex.shell.people.editing;
            if !s.hex.shell.people.editing {
                s.hex.shell.people.error = None;
            }
        },
    );
    let ask_switch = row_control(
        s,
        Switch::new(s.config.ask_when_unsure)
            .label("Ask me when unsure")
            .hide_label()
            .on_toggle(|s: &mut State| toggle_ask_when_unsure(s))
            .build(k),
    );
    let waiting = crate::ui::people::waiting_count(s);
    let mut rows = col()
        .w_full()
        .child(setting_row(
            s,
            "people-team-domains",
            "Our team domains",
            &summary,
            edit_button,
            !s.hex.shell.people.editing,
            p,
        ))
        .children(s.hex.shell.people.editing.then(|| domain_editor(s, k, p)))
        .child(setting_row(
            s,
            "people-ask-unsure",
            "Ask me when unsure",
            "New domains, personal email addresses and guests. You confirm once.",
            ask_switch,
            waiting > 0,
            p,
        ));
    if waiting > 0 {
        let noun = if waiting == 1 { "person" } else { "people" };
        let help = format!("{waiting} {noun} in People \u{203A} To confirm");
        let review = button("Review", "people-waiting-review", ButtonRole::Secondary, p).on_press(
            |s: &mut State| {
                s.people.search = TextEdit::default();
                s.open_people_tab(crate::ui::people::TO_CONFIRM);
            },
        );
        rows = rows.child(setting_row(
            s,
            "people-waiting",
            "Waiting for you",
            &help,
            review,
            false,
            p,
        ));
    }
    col()
        .key("settings-people-page")
        .w_full()
        .child(card("Who counts as our team", rows, p))
        .children(s.hex.shell.people.error.as_ref().map(|error| {
            roles::SMALL
                .wrap(error, p.warn)
                .role("alert")
                .key("people-settings-error")
                .mt(Space::X8)
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::hex::settings::{Page, navigate};
    use rune::Runtime;
    use std::collections::{BTreeMap, BTreeSet};

    fn test_state(root: &std::path::Path) -> State {
        let mut config = Config::default();
        config.features.people = true;
        std::fs::write(
            root.join("config.json"),
            serde_json::to_vec(&config).unwrap(),
        )
        .unwrap();
        let mut state = State::new();
        state.store.root = root.to_path_buf();
        state.config = Config::load_in(root).unwrap();
        state.open_hex();
        navigate(&mut state, Page::People, 0);
        state
    }

    fn runtime(state: State, size: (f32, f32), dark: bool) -> Runtime<State> {
        let env = rune::Env {
            system_dark: dark,
            ..rune::Env::default()
        };
        let mut rt = Runtime::with_text(
            state,
            crate::ui::view,
            size,
            env,
            rune::text::TextSystem::new(
                crate::ui::theme::fonts(),
                (crate::ui::theme::SANS, "Inter Variable"),
            ),
        );
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    fn tap(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.settle_all();
        rt.frame(0.0);
        rt.frame(0.25);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn meeting_with_people(root: &std::path::Path, id: &str, people: &[&str]) -> core::Meeting {
        let dir = root.join("fixture-meetings").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let summary = serde_json::json!({"title": "Practice meeting", "people": people});
        std::fs::write(dir.join("english-summary.json"), summary.to_string()).unwrap();
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::json!({"created_at_ms": chrono::Local::now().timestamp_millis()})
                .to_string(),
        )
        .unwrap();
        core::scan_in(&root.join("fixture-meetings"))
            .0
            .into_iter()
            .find(|m| m.id == id)
            .unwrap()
    }

    #[test]
    fn add_remove_duplicate_invalid_and_freemail_domains() {
        let root = tempfile::tempdir().unwrap();
        let mut s = test_state(root.path());

        s.hex.shell.people.domain_input = TextEdit::new("  NORTHWIND.EXAMPLE ");
        add_domain(&mut s);
        assert_eq!(s.config.team_domains, vec!["northwind.example"]);
        assert_eq!(s.hex.shell.people.error, None);

        s.hex.shell.people.domain_input = TextEdit::new("northwind.example");
        add_domain(&mut s);
        assert_eq!(s.config.team_domains, vec!["northwind.example"]);
        assert_eq!(s.hex.shell.people.error, None);
        assert!(s.hex.shell.saved.is_some());

        s.hex.shell.people.domain_input = TextEdit::new("gmail.com");
        add_domain(&mut s);
        assert_eq!(s.hex.shell.saved, None);
        assert_eq!(s.config.team_domains, vec!["northwind.example"]);
        assert_eq!(s.hex.shell.people.domain_input.text, "gmail.com");
        assert_eq!(
            s.hex.shell.people.error.as_deref(),
            Some("\"gmail.com\" is a personal email domain and can't be added as a team domain")
        );

        s.hex.shell.people.domain_input = TextEdit::new("not a domain");
        add_domain(&mut s);
        assert_eq!(s.config.team_domains, vec!["northwind.example"]);
        assert_eq!(
            s.hex.shell.people.error.as_deref(),
            Some("\"not a domain\" is not a valid domain")
        );

        remove_domain(&mut s, "northwind.example");
        assert!(s.config.team_domains.is_empty());
        assert!(
            Config::load_in(root.path())
                .unwrap()
                .team_domains
                .is_empty()
        );
    }

    #[test]
    fn domain_edits_keep_a_domain_another_window_saved() {
        let root = tempfile::tempdir().unwrap();
        let mut s = test_state(root.path());
        let mut other = Config::load_in(root.path()).unwrap();
        other.team_domains = vec!["northwind.example".into()];
        other.save(root.path()).unwrap();

        s.hex.shell.people.domain_input = TextEdit::new("northwind.co");
        add_domain(&mut s);
        assert_eq!(
            s.config.team_domains,
            vec!["northwind.example", "northwind.co"]
        );

        other.team_domains = vec!["northwind.co".into(), "northwind.net".into()];
        other.save(root.path()).unwrap();
        remove_domain(&mut s, "northwind.co");
        assert_eq!(
            Config::load_in(root.path()).unwrap().team_domains,
            vec!["northwind.net"]
        );
    }

    #[test]
    fn opening_the_rules_keeps_the_people_page_tab() {
        let root = tempfile::tempdir().unwrap();
        let mut s = test_state(root.path());
        let mut prefs = core::UiPrefs::load(root.path());
        prefs.settings_tabs.insert("People".into(), 1);
        prefs.save(root.path()).unwrap();

        s.go_home();
        s.open_hex();
        navigate(&mut s, Page::People, 0);
        navigate(&mut s, Page::Meetings, 0);
        let saved = core::UiPrefs::load(root.path()).settings_tabs;
        assert_eq!(saved.get("People"), Some(&1));
        assert_eq!(saved.get("Meetings"), Some(&0));
    }

    #[test]
    fn ask_when_unsure_switch_hides_waiting_without_deciding_side() {
        let root = tempfile::tempdir().unwrap();
        let mut s = test_state(root.path());
        s.people.prefs.people_existing_meetings = Some(BTreeSet::new());
        s.people.prefs.people_since_ms = Some(0);
        s.people.affiliations = core::people::Affiliations::with_roster(
            &s.config,
            "| Person | Role |\n|---|---|\n| Jamie | Designer |",
        );
        s.meetings = vec![meeting_with_people(root.path(), "m-1", &["Jamie"])];

        assert_eq!(crate::ui::people::waiting_count(&s), 1);
        toggle_ask_when_unsure(&mut s);
        assert!(!s.config.ask_when_unsure);
        assert_eq!(crate::ui::people::waiting_count(&s), 0);
        assert_eq!(
            s.people
                .affiliations
                .side("Jamie", &s.tasks.teams, &s.people.prefs),
            None
        );

        toggle_ask_when_unsure(&mut s);
        assert!(s.config.ask_when_unsure);
        assert_eq!(crate::ui::people::waiting_count(&s), 1);
    }

    #[test]
    fn a_failed_switch_save_says_so_with_the_domain_editor_closed() {
        let root = tempfile::tempdir().unwrap();
        let mut s = test_state(root.path());
        std::fs::write(root.path().join("config.json"), "not json").unwrap();
        toggle_ask_when_unsure(&mut s);
        assert!(s.config.ask_when_unsure);
        assert!(!s.hex.shell.people.editing);
        let rt = runtime(s, (1280.0, 900.0), false);
        assert!(rt.find("people-settings-error").is_some());
    }

    #[test]
    fn waiting_row_hides_when_zero_and_review_opens_to_confirm() {
        let root = tempfile::tempdir().unwrap();
        let s = test_state(root.path());
        let rt_empty = runtime(s, (1280.0, 900.0), false);
        assert!(
            rt_empty
                .elements()
                .iter()
                .all(|el| el.key.as_deref() != Some("people-waiting"))
        );

        let mut s = rt_empty.state;
        s.people.prefs.people_existing_meetings = Some(BTreeSet::new());
        s.people.prefs.people_since_ms = Some(0);
        s.people.affiliations = core::people::Affiliations::with_roster(
            &s.config,
            "| Person | Role |\n|---|---|\n| Jamie | Designer |",
        );
        s.meetings = vec![meeting_with_people(root.path(), "m-2", &["Jamie"])];
        s.people.search = TextEdit::new("nobody");

        let mut rt = runtime(s, (1280.0, 900.0), false);
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.key.as_deref() == Some("people-waiting"))
        );
        let (x, y) = rt
            .find("people-waiting-review")
            .expect("missing people-waiting-review");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        rt.settle_all();
        assert!(rt.state.page() == crate::ui::nav::Page::People);
        assert_eq!(rt.state.people.tab, crate::ui::people::TO_CONFIRM);
        assert!(rt.state.people.search.text.is_empty());
    }

    #[test]
    fn ask_off_never_decides_conflicting_saved_sides_with_team_domain() {
        let root = tempfile::tempdir().unwrap();
        let mut s = test_state(root.path());
        s.config.team_domains = vec!["northwind.example".into()];
        s.config.ask_when_unsure = false;
        s.people.prefs.people_existing_meetings = Some(BTreeSet::new());
        s.people.prefs.people_since_ms = Some(0);
        let team = |id: &str| core::Team {
            id: id.into(),
            name: id.into(),
            members: vec!["Avery Reed".into()],
            aliases: BTreeMap::from([
                ("Avery R".into(), "Avery Reed".into()),
                ("A. Reed".into(), "Avery Reed".into()),
            ]),
        };
        s.people.affiliations = core::people::Affiliations::identity(&s.config);
        s.tasks.teams.teams = vec![team("design"), team("research")];
        s.people
            .prefs
            .people_sides
            .insert(core::people::key("Avery R"), core::people::Side::OurTeam);
        s.people
            .prefs
            .people_sides
            .insert(core::people::key("A. Reed"), core::people::Side::External);
        s.companies.data.catalog.people.insert(
            core::people::key("Avery Reed"),
            core::companies::PersonLink {
                explicitly_unlinked: false,
                company_id: None,
                email: Some("avery@northwind.example".into()),
            },
        );
        s.meetings = vec![meeting_with_people(
            root.path(),
            "m-conflict",
            &["Avery Reed"],
        )];

        assert_eq!(crate::ui::people::waiting_count(&s), 0);
        let roster = crate::ui::people::roster(&s);
        assert_eq!(roster.len(), 1);
        assert_eq!(roster[0].side, None);
        assert_eq!(
            roster[0].suggestion,
            Some(core::people::SuggestionEvidence::ConflictingSides)
        );
    }

    #[test]
    fn settings_people_fits_at_390_and_1280_light_and_dark() {
        for dark in [false, true] {
            for width in [390.0, 1280.0] {
                let root = tempfile::tempdir().unwrap();
                let mut s = test_state(root.path());
                s.config.team_domains = vec!["northwind.example".into(), "northwind.co".into()];
                s.hex.shell.people.editing = true;
                let rt = runtime(s, (width, 900.0), dark);
                assert!(rt.elements().iter().any(|el| el.text.as_deref()
                    == Some(
                        "New domains, personal email addresses and guests. You confirm once."
                    )));
                assert!(
                    rt.elements()
                        .iter()
                        .any(|el| el.key.as_deref() == Some("settings-people-page")),
                    "missing page at width={width} dark={dark}"
                );
                let elements = rt.elements();
                let overflow = elements
                    .iter()
                    .filter(|el| {
                        el.key
                            .as_deref()
                            .is_some_and(|key| key.starts_with("people-"))
                    })
                    .find(|el| el.rect[0] + el.rect[2] > width + 1.0);
                assert!(
                    overflow.is_none(),
                    "overflow at width={width} dark={dark}: {:?}",
                    overflow.and_then(|el| el.key.as_deref())
                );
            }
        }
    }

    #[test]
    fn pasted_team_domains_add_each_or_reject_all_on_invalid() {
        let _scoped = crate::test_paths::scoped();
        for newline in ["\n", "\r\n"] {
            let root = tempfile::tempdir().unwrap();
            let mut rt = runtime(test_state(root.path()), (1280.0, 900.0), false);
            tap(&mut rt, "people-domains-edit");
            tap(&mut rt, "people-domain-input");
            assert!(rt.state.hex.shell.people.domain_input.focused);

            rt.paste(["northwind.example", "contoso.example"].join(newline));
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(
                rt.state.hex.shell.people.domain_input.text,
                "northwind.example, contoso.example"
            );
            tap(&mut rt, "people-domain-add");
            assert_eq!(
                rt.state.config.team_domains,
                vec!["northwind.example", "contoso.example"]
            );
            assert_eq!(
                Config::load_in(root.path()).unwrap().team_domains,
                vec!["northwind.example", "contoso.example"]
            );
            assert!(rt.state.hex.shell.people.domain_input.text.is_empty());
            assert_eq!(rt.state.hex.shell.people.error, None);

            tap(&mut rt, "people-domain-input");
            rt.paste("fabrikam.example");
            rt.settle_all();
            rt.frame(0.0);
            tap(&mut rt, "people-domain-add");
            assert_eq!(
                rt.state.config.team_domains,
                vec!["northwind.example", "contoso.example", "fabrikam.example"]
            );
            assert!(rt.state.hex.shell.people.domain_input.text.is_empty());
            assert_eq!(rt.state.hex.shell.people.error, None);

            let invalid_root = tempfile::tempdir().unwrap();
            let mut rt = runtime(test_state(invalid_root.path()), (1280.0, 900.0), false);
            tap(&mut rt, "people-domains-edit");
            tap(&mut rt, "people-domain-input");
            rt.paste(["northwind.example", "not a domain", "contoso.example"].join(newline));
            rt.settle_all();
            rt.frame(0.0);
            tap(&mut rt, "people-domain-add");
            assert!(rt.state.config.team_domains.is_empty());
            assert!(
                Config::load_in(invalid_root.path())
                    .unwrap()
                    .team_domains
                    .is_empty()
            );
            assert_eq!(rt.state.hex.shell.saved, None);
            assert_eq!(
                rt.state.hex.shell.people.domain_input.text,
                "northwind.example, not a domain, contoso.example"
            );
            assert_eq!(
                rt.state.hex.shell.people.error.as_deref(),
                Some("\"not a domain\" is not a valid domain")
            );
            assert!(rt.find("people-settings-error").is_some());

            rt.update(|s, _| s.hex.shell.people.domain_input = TextEdit::default());
            rt.frame(0.0);
            tap(&mut rt, "people-domain-input");
            rt.paste(["northwind.example", "gmail.com"].join(newline));
            rt.settle_all();
            rt.frame(0.0);
            tap(&mut rt, "people-domain-add");
            assert!(rt.state.config.team_domains.is_empty());
            assert!(
                Config::load_in(invalid_root.path())
                    .unwrap()
                    .team_domains
                    .is_empty()
            );
            assert_eq!(
                rt.state.hex.shell.people.domain_input.text,
                "northwind.example, gmail.com"
            );
            assert_eq!(rt.state.hex.shell.saved, None);
            assert_eq!(
                rt.state.hex.shell.people.error.as_deref(),
                Some(
                    "\"gmail.com\" is a personal email domain and can't be added as a team domain"
                )
            );
            assert!(rt.find("people-settings-error").is_some());
            assert!(rt.elements().iter().any(|e| {
                !e.exiting
                    && e.key.as_deref() == Some("people-settings-error")
                    && e.text.as_deref()
                        == Some(
                            "\"gmail.com\" is a personal email domain and can't be added as a team domain"
                        )
            }));
        }
    }
}
