//! Compact manual teams and their guarded editor.
use super::{
    State, cards, icons,
    kit::{
        button::{ButtonVariant, button as kit_button},
        tokens::{Elevation, Radius, Size, Space},
    },
    people::TeamEditor,
    roles,
    theme::Palette,
    widgets::{ButtonDisabled, hairline, pressable},
};
use crate::ui::kit::line_input::LineInput;
use rune::{El, Key, KeyEvent, TextEdit, Tx, col, el, row};
use rune_kit::{Kit, TextInput};
use sidenote::core;

pub(super) enum EditorOrigin {
    Add,
    Edit { id: String, name: String },
}

pub fn open(s: &mut State, original: Option<core::Team>) {
    if s.edit_busy {
        return;
    }
    let team = original.clone().unwrap_or_default();
    s.tasks.team_name = TextEdit::new(team.name);
    s.tasks.team_members = TextEdit::new(team.members.join(", "));
    s.tasks.team_aliases = TextEdit::new(
        team.aliases
            .iter()
            .map(|(a, m)| format!("{a} = {m}"))
            .collect::<Vec<_>>()
            .join(", "),
    );
    s.tasks.teams_notice = None;
    s.people.detail = None;
    s.people.team_editor_hidden = false;
    s.people.team_editor_origin = None;
    s.people.team_editor = Some(TeamEditor {
        original,
        advanced: false,
        remove_confirm: false,
        member_search: TextEdit::default(),
    });
    super::scene_scroll(s, "team-editor");
}

fn open_or_resume(s: &mut State, original: Option<core::Team>, tx: &mut Tx) {
    if s.edit_busy {
        return;
    }
    let origin = original
        .as_ref()
        .map_or(EditorOrigin::Add, |team| EditorOrigin::Edit {
            id: team.id.clone(),
            name: team.name.clone(),
        });
    if s.people.team_editor_hidden
        && let Some(editor) = &s.people.team_editor
        && editor.original.as_ref().map(|team| &team.name)
            == original.as_ref().map(|team| &team.name)
    {
        s.people.detail = None;
        s.people.team_editor_hidden = false;
    } else {
        open(s, original);
    }
    if s.page() == super::nav::Page::People {
        s.people.team_editor_origin = Some(origin);
        tx.focus("team-name", tx.by_keys() || tx.focus_visible());
    }
}

pub(super) fn restore_editor_focus(s: &mut State, tx: &mut Tx) {
    let Some(origin) = s.people.team_editor_origin.take() else {
        return;
    };
    if s.people.tab == 2 || s.people.detail.is_some() {
        return;
    }
    let target = match origin {
        _ if !s.people.teams_open => "people-grouping".into(),
        EditorOrigin::Add => "team-add".into(),
        EditorOrigin::Edit { id, name } => s
            .tasks
            .teams
            .teams
            .iter()
            .position(|team| {
                if id.is_empty() {
                    team.name == name
                } else {
                    team.id == id
                }
            })
            .map_or_else(|| "people-grouping".into(), |i| format!("team-edit-{i}")),
    };
    tx.focus(&target, true);
    tx.scroll_into_view_in("people-scroll", target);
}

pub fn cancel(s: &mut State) {
    if s.edit_busy {
        return;
    }
    s.people.team_editor = None;
    s.people.team_editor_hidden = false;
    s.tasks.team_name = TextEdit::default();
    s.tasks.team_members = TextEdit::default();
    s.tasks.team_aliases = TextEdit::default();
    s.tasks.teams_notice = None;
}
fn form_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if e.key == Key::Escape {
        cancel(s);
        tx.blur();
        true
    } else {
        false
    }
}
fn save(s: &mut State) {
    if s.edit_busy {
        return;
    }
    let Some(editor) = &s.people.team_editor else {
        return;
    };
    let name = s.tasks.team_name.text.trim().to_string();
    if name.is_empty() {
        s.tasks.teams_notice = Some("Enter a team name.".into());
        return;
    }
    if s.tasks.teams.teams.iter().any(|team| {
        core::people::key(&team.name) == core::people::key(&name)
            && editor
                .original
                .as_ref()
                .is_none_or(|old| core::people::key(&old.name) != core::people::key(&team.name))
    }) {
        s.tasks.teams_notice = Some("Use a different name for each team.".into());
        return;
    }
    let members = s
        .tasks
        .team_members
        .text
        .split(',')
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    let mut aliases = std::collections::BTreeMap::new();
    for pair in s
        .tasks
        .team_aliases
        .text
        .split(',')
        .map(str::trim)
        .filter(|a| !a.is_empty())
    {
        let Some((alias, member)) = pair.split_once('=') else {
            s.tasks.teams_notice = Some("Write each spelling as spelling = member.".into());
            return;
        };
        if alias.trim().is_empty()
            || !members
                .iter()
                .any(|m| m.eq_ignore_ascii_case(member.trim()))
        {
            s.tasks.teams_notice = Some("Each spelling needs a member listed above.".into());
            return;
        }
        aliases.insert(alias.trim().into(), member.trim().into());
    }
    s.publish_edit(super::edit_worker::Job::TeamEdit {
        store: s.tasks.store.clone(),
        original: editor.original.clone(),
        replacement: Some(core::Team {
            id: editor
                .original
                .as_ref()
                .map(|t| t.id.clone())
                .unwrap_or_default(),
            name,
            members,
            aliases,
        }),
    });
}
fn native_field(input: El, focused: bool, p: Palette) -> El {
    input
        .w_full()
        .border(
            Elevation::RING_SPREAD,
            if focused { p.accent } else { p.field_line },
        )
        .radius(crate::ui::kit::tokens::corner(Radius::ROW))
        .fill(p.bg)
}

pub(super) fn editor(s: &State, k: &Kit, p: Palette) -> El {
    let editor = s.people.team_editor.as_ref().unwrap();
    let selected_count = s
        .tasks
        .team_members
        .text
        .split(',')
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .count();
    let members_heading = if selected_count == 0 {
        "Members".to_string()
    } else {
        format!("Members \u{b7} {selected_count} selected")
    };
    let mut out = col()
        .key("team-editor")
        .w_full()
        .px(Space::X16)
        .py(Space::X14)
        .gap(Space::X10)
        .children(
            s.tasks
                .teams_notice
                .as_ref()
                .filter(|_| s.page() == super::nav::Page::People)
                .map(|message| {
                    roles::SMALL
                        .wrap(message, p.warn)
                        .role("status")
                        .key("team-editor-notice")
                }),
        )
        .child(
            roles::TITLE
                .bold()
                .wrap(
                    if editor.original.is_some() {
                        "Edit team"
                    } else {
                        "New team"
                    },
                    p.ink,
                )
                .key("team-editor-heading"),
        )
        .child(
            col()
                .w_full()
                .gap(Space::X4)
                .child(
                    roles::META
                        .medium()
                        .wrap("Team name", p.soft)
                        .key("team-name-label"),
                )
                .child(native_field(
                    TextInput::new(&s.tasks.team_name)
                        .plain()
                        .placeholder("Example: Design")
                        .on_line_edit(|s: &mut State| &mut s.tasks.team_name)
                        .on_key(form_key)
                        .on_submit(|s: &mut State, _| save(s))
                        .disabled(s.edit_busy)
                        .height(Size::ROW)
                        .build(k)
                        .key("team-name"),
                    s.tasks.team_name.focused,
                    p,
                )),
        )
        .child(
            roles::META
                .medium()
                .wrap(members_heading, p.soft)
                .key("team-members-label"),
        );
    let people = super::people::roster(s);
    let mut names = std::collections::BTreeMap::new();
    for name in s.tasks.teams.teams.iter().flat_map(|t| &t.members).chain(
        people
            .iter()
            .filter(|person| person.side == Some(core::people::Side::OurTeam))
            .map(|p| &p.name),
    ) {
        names.insert(core::people::key(name), name.clone());
    }
    if names.len() > 12 {
        let mut search = TextInput::new(&editor.member_search)
            .plain()
            .placeholder("Find a member")
            .leading_icon(&icons::SEARCH)
            .leading_icon_size(icons::INLINE)
            .on_line_edit(|s: &mut State| &mut s.people.team_editor.as_mut().unwrap().member_search)
            .on_key(form_key)
            .height(Size::CONTROL)
            .build(k)
            .key("team-member-search")
            .radius(crate::ui::kit::tokens::corner(Radius::ROW))
            .fill(p.chip)
            .w_full();
        if p.is_dark() {
            search = search.border(Elevation::RING_SPREAD, p.field_line);
        }
        out = out.child(search);
    }
    let mut choices = row()
        .key("team-members")
        .w_full()
        .flex_wrap()
        .gap(Space::X6);
    if names.is_empty() {
        out = out.child(roles::META.wrap(
            "Teammates appear here after meetings, or mark someone as Our team in People.",
            p.faint,
        ));
    }
    let query = core::normalize_search_text(&editor.member_search.text);
    for name in names
        .into_values()
        .filter(|n| core::normalize_search_text(n).contains(&query))
    {
        let selected = s
            .tasks
            .team_members
            .text
            .split(',')
            .any(|m| m.trim().eq_ignore_ascii_case(&name));
        let mut chip = row()
            .h(Size::CHIP)
            .px(Space::X10)
            .gap(Space::X4)
            .items_center()
            .radius(Radius::CHIP)
            .fill(if selected { p.sel } else { p.chip })
            .hover(p.button_hover)
            .children(selected.then(|| icons::draw(&icons::CHECK, icons::INLINE, p.ink)))
            .child(if selected {
                roles::CONTROL.medium().line(&name, p.ink)
            } else {
                roles::CONTROL.line(&name, p.soft)
            });
        if selected {
            chip = chip.border(Elevation::RING_SPREAD, p.field_line);
        }
        choices = choices.child(
            pressable(chip)
                .key(format!("team-member-{}", core::people::key(&name)))
                .label(&name)
                .role("checkbox")
                .checked(selected)
                .focus_ring(Space::X2, Space::X1, p.accent)
                .button_disabled(s.edit_busy)
                .on_press(move |s: &mut State| {
                    let mut members = s
                        .tasks
                        .team_members
                        .text
                        .split(',')
                        .map(str::trim)
                        .filter(|m| !m.is_empty())
                        .map(str::to_string)
                        .collect::<Vec<_>>();
                    if selected {
                        members.retain(|m| !m.eq_ignore_ascii_case(&name));
                    } else {
                        members.push(name.clone());
                    }
                    s.tasks.team_members = TextEdit::new(members.join(", "));
                }),
        );
    }
    out = out.child(choices).child(
        cards::fold_control("Advanced", "team-advanced", editor.advanced, p)
            .button_disabled(s.edit_busy)
            .on_press(|s: &mut State| {
                if let Some(e) = &mut s.people.team_editor {
                    e.advanced = !e.advanced;
                }
            }),
    );
    if editor.advanced {
        out = out
            .child(
                roles::META
                    .medium()
                    .wrap("Transcript aliases", p.soft)
                    .key("team-aliases-label"),
            )
            .child(
                roles::META
                    .wrap(
                        "Link alternate spellings like Alex C = Alex Chen, separated by commas. Each name on the right must be a member above.",
                        p.faint,
                    )
                    .key("team-aliases-help"),
            )
            .child(native_field(
                TextInput::new(&s.tasks.team_aliases)
                    .plain()
                    .placeholder("Alex C = Alex Chen")
                    .on_list_edit(|s: &mut State| &mut s.tasks.team_aliases)
                    .on_key(form_key)
                    .on_submit(|s: &mut State, _| save(s))
                    .disabled(s.edit_busy)
                    .height(Size::ROW)
                    .build(k)
                    .key("team-aliases"),
                s.tasks.team_aliases.focused,
                p,
            ));
    }
    if let Some(original) = &editor.original
        && editor.remove_confirm
    {
        let original = original.clone();
        out = out
            .child(
                roles::SMALL
                    .wrap(
                        "Remove this team and its member list? Meeting summaries and tasks stay intact.",
                        p.warn,
                    )
                    .key("team-remove-warning"),
            )
            .child(
                row()
                    .key("team-remove-confirm-row")
                    .gap(Space::X8)
                    .child(
                        kit_button("Keep team", ButtonVariant::Neutral, p)
                            .key("team-keep")
                            .on_press(|s: &mut State| {
                                if let Some(e) = &mut s.people.team_editor {
                                    e.remove_confirm = false;
                                }
                            }),
                    )
                    .child(
                        kit_button("Remove team", ButtonVariant::Danger, p)
                            .key("team-remove-confirm")
                            .button_disabled(s.edit_busy)
                            .on_press(move |s: &mut State| {
                                s.publish_edit(super::edit_worker::Job::TeamEdit {
                                    store: s.tasks.store.clone(),
                                    original: Some(original.clone()),
                                    replacement: None,
                                });
                            }),
                    ),
            );
    }
    let mut footer = row()
        .key("team-editor-footer")
        .w_full()
        .flex_wrap()
        .pt(Space::X6)
        .gap(Space::X8)
        .child(
            kit_button("Save team", ButtonVariant::Primary, p)
                .key("team-save")
                .button_disabled(s.edit_busy)
                .on_press(save),
        )
        .child(
            kit_button("Cancel", ButtonVariant::Neutral, p)
                .key("team-cancel")
                .button_disabled(s.edit_busy)
                .on_press(cancel),
        );
    if editor.original.is_some() && !editor.remove_confirm {
        footer = footer.child(el().grow(1.0)).child(
            kit_button("Remove team", ButtonVariant::Danger, p)
                .key("team-remove")
                .button_disabled(s.edit_busy)
                .on_press(|s: &mut State| {
                    if let Some(e) = &mut s.people.team_editor {
                        e.remove_confirm = true;
                    }
                }),
        );
    }
    out.child(footer)
}
pub fn section(s: &State, k: &Kit, p: Palette) -> El {
    let inline = s.page() != super::nav::Page::People;
    let count = s.tasks.teams.teams.len();
    let mut out = col()
        .key("settings-teams")
        .fill(super::hex::settings::group_highlight(
            s,
            "settings-teams",
            p,
        ))
        .w_full()
        .mt(Space::X12)
        .gap(Space::X8)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    row()
                        .gap(Space::X6)
                        .items_center()
                        .child(roles::GROUP.wrap("Teams", p.ink))
                        .children(
                            (count > 0).then(|| roles::META.line(count.to_string(), p.faint)),
                        ),
                )
                .child(
                    kit_button("Add team", ButtonVariant::Primary, p)
                        .key("team-add")
                        .button_disabled(s.edit_busy)
                        .on_press(|s: &mut State, tx: &mut rune::Tx| open_or_resume(s, None, tx)),
                ),
        );
    let mut panel = cards::panel(p);
    if s.tasks.teams.teams.is_empty() {
        panel = panel.child(
            roles::SMALL
                .wrap(
                    "No teams yet. Add a team to group teammates and link transcript spellings.",
                    p.soft,
                )
                .padding(Space::X14),
        );
    }
    for (i, team) in s.tasks.teams.teams.iter().enumerate() {
        if i > 0 {
            panel = panel.child(hairline(p));
        }
        let original = team.clone();
        let opened = s
            .people
            .team_editor
            .as_ref()
            .and_then(|e| e.original.as_ref())
            .is_some_and(|t| t.name == team.name)
            && (inline || !s.people.team_editor_hidden);
        let (action, chevron) = if opened {
            ("Close", &icons::CHEVRON_DOWN)
        } else {
            ("Edit", &icons::CHEVRON_RIGHT)
        };
        let summary = if team.members.is_empty() {
            "No members yet".to_string()
        } else {
            team.members.join(", ")
        };
        panel = panel.child(
            cards::row_shell()
                .key(format!("team-row-{i}"))
                .items_center()
                .child(cards::copy(
                    roles::NAME.wrap(&team.name, p.ink),
                    &summary,
                    p,
                ))
                .child(
                    kit_button(action, ButtonVariant::Neutral, p)
                        .child(icons::draw(chevron, icons::INLINE, p.soft).a11y_hidden())
                        .key(format!("team-edit-{i}"))
                        .label(format!("{action} {}", team.name))
                        .self_center()
                        .button_disabled(s.edit_busy)
                        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                            if opened {
                                cancel(s)
                            } else {
                                open_or_resume(s, Some(original.clone()), tx)
                            }
                        }),
                ),
        );
        if inline && opened {
            panel = panel.child(hairline(p)).child(editor(s, k, p));
        }
    }
    if inline
        && s.people
            .team_editor
            .as_ref()
            .is_some_and(|e| e.original.is_none())
    {
        panel = panel.child(hairline(p)).child(editor(s, k, p));
    }
    out = out.child(panel);
    if let Some(message) = &s.tasks.teams_notice
        && (inline || s.people.team_editor.is_none())
    {
        out = out.child(
            roles::SMALL
                .wrap(
                    message,
                    if message == "Teams saved" {
                        p.ok
                    } else {
                        p.warn
                    },
                )
                .role("status"),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::{BTreeMap, BTreeSet},
        time::Duration,
    };

    fn tap(rt: &mut rune::Runtime<State>, key: &str) {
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

    fn drain(rt: &mut rune::Runtime<State>) {
        rt.update(|s, _| {
            while s.edit_busy {
                let event = s.events_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                s.apply_event(event);
            }
        });
        rt.settle_all();
        rt.frame(0.0);
    }

    #[test]
    fn team_editor_lists_domain_only_our_team_person() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("meetings").join("team-domain-1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("english-summary.json"),
            serde_json::json!({"title":"Sync","people":["Jordan Park"],"todo":[]}).to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::json!({"created_at_ms": chrono::Local::now().timestamp_millis()})
                .to_string(),
        )
        .unwrap();
        let (meetings, errors) = core::scan_in(&root.path().join("meetings"));
        assert!(errors.is_empty());

        let mut s = State::new();
        s.config.features.people = true;
        s.config.team_domains = vec!["northwind.example".into()];
        s.people.prefs.people_existing_meetings = Some(BTreeSet::new());
        s.people.prefs.people_since_ms = Some(0);
        s.meetings = meetings;
        s.companies.data.catalog.people.insert(
            core::people::key("Jordan Park"),
            core::companies::PersonLink {
                explicitly_unlinked: false,
                company_id: None,
                email: Some("jordan@northwind.example".into()),
            },
        );
        s.open_people();
        open(&mut s, None);

        let mut rt = rune::Runtime::with_text(
            s,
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
        let labels: Vec<_> = rt
            .elements()
            .into_iter()
            .filter_map(|el| el.label)
            .collect();
        assert!(
            labels.iter().any(|label| label.contains("Jordan Park")),
            "expected Jordan Park in team editor candidates, got {labels:?}"
        );
    }

    #[test]
    fn pasted_team_aliases_save_as_separate_entries() {
        crate::test_paths::isolate();
        for (pasted, shown, pairs) in [
            (
                "Jord = Jordan Park\nSam R = Sam Rivera",
                "Jord = Jordan Park, Sam R = Sam Rivera",
                [("Jord", "Jordan Park"), ("Sam R", "Sam Rivera")],
            ),
            (
                "Jord = Jordan Park\r\nSam R = Sam Rivera",
                "Jord = Jordan Park, Sam R = Sam Rivera",
                [("Jord", "Jordan Park"), ("Sam R", "Sam Rivera")],
            ),
            (
                "JP = Jordan Park, SR = Sam Rivera",
                "JP = Jordan Park, SR = Sam Rivera",
                [("JP", "Jordan Park"), ("SR", "Sam Rivera")],
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut s = State::new();
            s.config.features.people = true;
            s.tasks.store = core::TaskStore::new(root.path().to_path_buf());
            s.tasks.teams = core::Teams::default();
            s.open_people();
            open(&mut s, None);
            s.tasks.team_name = TextEdit::new("Design");
            s.tasks.team_members = TextEdit::new("Jordan Park, Sam Rivera");

            let mut rt = rune::Runtime::with_text(
                s,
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

            tap(&mut rt, "team-advanced");
            tap(&mut rt, "team-aliases");
            assert!(rt.state.tasks.team_aliases.focused);
            rt.paste(pasted);
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(rt.state.tasks.team_aliases.text, shown);

            tap(&mut rt, "team-save");
            drain(&mut rt);

            let want: BTreeMap<String, String> = pairs
                .into_iter()
                .map(|(a, m)| (a.to_string(), m.to_string()))
                .collect();
            assert_eq!(rt.state.tasks.teams_notice.as_deref(), Some("Teams saved"));
            assert_eq!(rt.state.tasks.teams.teams[0].aliases, want);
            let on_disk = core::TaskStore::new(root.path().to_path_buf())
                .load_teams()
                .unwrap();
            assert_eq!(on_disk.teams[0].aliases, want);
        }
    }

    #[test]
    fn pasting_member_name_after_equals_in_edit_team_saves_alias() {
        crate::test_paths::isolate();
        for newline in ["\n", "\r\n"] {
            let root = tempfile::tempdir().unwrap();
            let store = core::TaskStore::new(root.path().to_path_buf());
            let existing = core::Team {
                id: "northwind-design".into(),
                name: "Northwind".into(),
                members: vec!["Sam Rivera".into(), "Priya Shah".into()],
                aliases: BTreeMap::new(),
            };
            let teams = core::Teams {
                teams: vec![existing.clone()],
            };
            store.save_teams(&teams).unwrap();

            let mut s = State::new();
            s.config.features.people = true;
            s.tasks.store = store;
            s.tasks.teams = teams;
            s.open_people();
            open(&mut s, Some(existing));

            let mut rt = rune::Runtime::with_text(
                s,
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

            tap(&mut rt, "team-advanced");
            tap(&mut rt, "team-aliases");
            assert!(rt.state.tasks.team_aliases.focused);
            rt.key(Key::Text("Sammy = ".into()).into());
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(rt.state.tasks.team_aliases.text, "Sammy = ");

            rt.paste(format!("Sam Rivera{newline}"));
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(rt.state.tasks.team_aliases.text, "Sammy = Sam Rivera");

            rt.key(Key::Text(", Pri = ".into()).into());
            rt.paste(format!("Priya Shah{newline}"));
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(
                rt.state.tasks.team_aliases.text,
                "Sammy = Sam Rivera, Pri = Priya Shah"
            );

            tap(&mut rt, "team-save");
            drain(&mut rt);

            let want = BTreeMap::from([
                (String::from("Sammy"), String::from("Sam Rivera")),
                (String::from("Pri"), String::from("Priya Shah")),
            ]);
            assert_eq!(rt.state.tasks.teams_notice.as_deref(), Some("Teams saved"));
            assert_eq!(rt.state.tasks.teams.teams[0].aliases, want);
            let on_disk = core::TaskStore::new(root.path().to_path_buf())
                .load_teams()
                .unwrap();
            assert_eq!(on_disk.teams[0].aliases, want);
        }
    }

    #[test]
    fn member_search_finds_a_person_by_the_name_shown() {
        let _scoped = crate::test_paths::scoped();
        for name in ["Jordan\nPark", "Jordan\r\nPark", "Jordan  Park"] {
            let mut s = State::new();
            s.config.features.people = true;
            s.open_people();
            open(&mut s, None);
            s.tasks.teams.teams = vec![core::Team {
                id: "design".into(),
                name: "Design".into(),
                members: vec![name.into(), "Riley Stone".into()],
                aliases: BTreeMap::new(),
            }];
            s.people.team_editor.as_mut().unwrap().member_search = TextEdit::new("jordan  park");
            let mut rt =
                rune::Runtime::new(s, crate::ui::view, (1280.0, 900.0), rune::Env::default());
            rt.settle_all();
            rt.frame(0.0);
            let key = |name: &str| format!("team-member-{}", core::people::key(name));
            assert!(rt.find(&key(name)).is_some(), "{name:?}");
            assert!(rt.find(&key("Riley Stone")).is_none(), "{name:?}");
        }
    }
}
