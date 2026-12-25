use super::icons;
use super::kit::button::{ButtonVariant, button as kit_button};
use super::kit::tokens::{Radius, Space};
use super::widgets::ButtonDisabled;
use super::{Event, State, roles, theme::Palette};
use rune::{El, col, el, row};
use sidenote::core::mcp_connect::{self, Agent, Client, Status};

#[derive(Default)]
pub struct Connection {
    pub client: Client,
    pub busy: bool,
    pub show_details: bool,
    pub show_all: bool,
    pub agents: Vec<Agent>,
    pub results: Vec<(Client, Result<String, String>)>,
}
pub struct Update {
    pub agents: Vec<Agent>,
    pub results: Vec<(Client, Result<String, String>)>,
}
impl State {
    pub(crate) fn connect_agents(&mut self, add: bool, client: Option<Client>) {
        if self.connection.busy || super::isolated() {
            return;
        }
        self.connection.busy = true;
        if add {
            self.connection.results.clear();
        }
        let events = self.events_tx.clone();
        let wake = self.waker.clone();
        std::thread::spawn(move || {
            let agents = mcp_connect::discover();
            let selected: Vec<_> = agents
                .into_iter()
                .filter(|a| client.is_none_or(|c| c == a.client))
                .collect();
            let results = if add {
                match std::env::current_exe() {
                    Ok(exe) => mcp_connect::add_all(&selected, &exe),
                    Err(_) => selected
                        .iter()
                        .map(|a| {
                            (
                                a.client,
                                Err("Could not find Sidenote's executable.".into()),
                            )
                        })
                        .collect(),
                }
            } else {
                vec![]
            };
            let _ = events.send(Event::McpConnected(Update {
                agents: mcp_connect::discover(),
                results,
            }));
            if let Some(wake) = wake {
                wake();
            }
        });
    }
}
/// A kit push button under its element key.
fn push_button(label: &str, key: &str, variant: ButtonVariant, p: Palette) -> El {
    kit_button(label, variant, p).key(key)
}
/// A line under a row, indented to the settings row inset. The text may hold a long path, so it
/// gets break points; they are for display only and never reach a copy.
fn note(line: El) -> El {
    col().w_full().min_w(0.0).px(Space::X16).child(line)
}
/// The paste guidance an open row shows above [`config_details`], which names the file. It shares
/// the row inset.
fn paste_notes(agent: &Agent, p: Palette) -> El {
    let path = agent.path.display().to_string();
    let instruction = agent.paste_note().replace(&format!(" of {path}"), "");
    col()
        .w_full()
        .min_w(0.0)
        .px(Space::X16)
        .py(Space::X8)
        .gap(Space::X4)
        .child(
            roles::SMALL
                .wrap(breakable(&instruction), p.soft)
                .role("status"),
        )
        .child(roles::META.wrap(agent.empty_file_note(), p.soft))
}
/// What adding an app reported, without the paste steps: those hold the config path and show
/// only while the app is open.
fn result_text(agent: &Agent, text: &str) -> String {
    text.replace(&agent.paste_note(), "").trim_end().to_owned()
}
fn breakable(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut run = 0;
    for c in text.chars() {
        out.push(c);
        run = if c.is_whitespace() { 0 } else { run + 1 };
        if matches!(c, '\\' | '/') || run == 20 {
            out.push('\u{200b}');
            run = 0;
        }
    }
    out
}
/// The config an open row shows, in the row's own inset.
fn config_details(agent: &Agent, exe: &std::path::Path, p: Palette) -> El {
    let client = agent.client;
    let config = agent.paste_config(exe);
    let (intro, copy, after) = if matches!(client, Client::ClaudeCode) {
        (
            "Or run this command in PowerShell:",
            "Copy command",
            "Restart its MCP session after setup. The button uses Claude Code to manage its own config.",
        )
    } else {
        (
            if client.adds_by_cli() {
                "Merge this into your config, keeping the other entries:"
            } else {
                "The entry that Copy config copies:"
            },
            "Copy config",
            "Restart or reconnect your AI app after pasting. Sidenote does not edit this app's config.",
        )
    };
    col()
        .w_full()
        .min_w(0.0)
        .px(Space::X16)
        .pb(Space::X8)
        .gap(Space::X8)
        .child(roles::META.wrap(
            breakable(&format!("Config file: {}", agent.path.display())),
            p.soft,
        ))
        .child(roles::SMALL.wrap(intro, p.soft))
        .child(
            col()
                .w_full()
                .px(Space::X12)
                .py(Space::X12)
                .radius(crate::ui::kit::tokens::corner(Radius::ROW))
                .fill(p.chip)
                .child(roles::SMALL.wrap(config.clone(), p.ink)),
        )
        .child(
            row().child(
                push_button(copy, "connect-copy", ButtonVariant::Neutral, p).on_press(
                    move |s: &mut State, tx: &mut rune::Tx| {
                        tx.copy(config.clone());
                        s.show_toast("Copied", tx);
                    },
                ),
            ),
        )
        .child(roles::META.wrap(after, p.soft))
        .child(roles::META.wrap(
            "Feature switches change what Sidenote shows. They do not limit what connected apps can read through meetings.",
            p.soft,
        ))
}
pub fn section(s: &State, p: Palette) -> El {
    let mut body = col().w_full().gap(Space::X8)
        .child(roles::SMALL.wrap("Connected apps can read your meetings, typed notes, tasks and memory through this connection, and send what they read to their AI provider.",p.soft).px(Space::X16).py(Space::X14));
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(_) => {
            return body.child(note(roles::SMALL.wrap(
                "Could not find this executable. Reopen Sidenote and try again.",
                p.warn,
            )));
        }
    };
    let busy = s.connection.busy;
    let mut agents: Vec<_> = s
        .connection
        .agents
        .iter()
        .filter(|a| a.client.visible(cfg!(target_os = "linux")))
        .collect();
    agents.sort_by_key(|a| a.status == Status::NotInstalled);
    let missing = agents.iter().any(|a| a.status == Status::NotInstalled);
    for agent in agents {
        let client = agent.client;
        if agent.status == Status::NotInstalled && !s.connection.show_all {
            continue;
        }
        let open = s.connection.show_details && s.connection.client == client;
        let chevron = icons::draw(
            if open {
                &icons::CHEVRON_DOWN
            } else {
                &icons::CHEVRON_RIGHT
            },
            icons::INLINE,
            p.soft,
        )
        .a11y_hidden();
        let paste = agent.status == Status::NotAdded && !client.adds_by_cli();
        let phone = s.app_w.get() < super::hex::settings::DRAWER_AT;
        let mut control = row().items_center().flex_wrap().gap(Space::X8);
        if phone {
            control = control.w_full();
        }
        if paste {
            let text = agent.paste_config(&exe);
            let folder = agent.path.parent().map(std::path::Path::to_path_buf);
            control = control
                .child(
                    push_button(
                        "Copy config",
                        &format!("connect-{}-copy", client.name()),
                        ButtonVariant::Neutral,
                        p,
                    )
                    .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                        tx.copy(text.clone());
                        s.show_toast("Copied", tx);
                    }),
                )
                .child(
                    push_button(
                        "Open config folder",
                        &format!("connect-{}-folder", client.name()),
                        ButtonVariant::Neutral,
                        p,
                    )
                    .on_press(move |s: &mut State| {
                        if rune::tooling::headless_run().is_some() {
                            return;
                        }
                        if !folder
                            .as_deref()
                            .is_some_and(|f| sidenote::platform::open_folder(f).is_ok())
                        {
                            s.notice = Some("Could not open the config folder.".into());
                        }
                    }),
                );
        } else if agent.status == Status::Added {
            control =
                control.child(icons::draw(&icons::CHECK, icons::INLINE, p.soft).a11y_hidden());
        } else {
            let label = match agent.status {
                Status::NotAdded => "Add",
                _ => "Not installed",
            };
            let mut action = push_button(
                label,
                &format!("connect-{}-add", client.name()),
                ButtonVariant::Neutral,
                p,
            )
            .button_disabled(busy || agent.status != Status::NotAdded);
            if !busy && agent.status == Status::NotAdded {
                action = action.on_press(move |s: &mut State| s.connect_agents(true, Some(client)));
            }
            control = control.child(action);
        }
        if phone {
            control = control.child(el().grow(1.0));
        }
        control = control.child(chevron);
        body = body.child(
            super::widgets::pressable(super::hex::settings::setting_row(
                s,
                &format!("connect-{}", client.name()),
                client.name(),
                agent.status.text(),
                control,
                false,
                p,
            ))
            .focus_ring(2.0, -2.0, p.accent)
            .label(format!("Show config for {}", client.name()))
            .expanded(open)
            .press_on_return()
            .on_press(move |s: &mut State| {
                s.connection.client = client;
                s.connection.show_details = !open;
            }),
        );
        if let Some((_, result)) = s.connection.results.iter().find(|(c, _)| *c == client) {
            let (Ok(text) | Err(text)) = result;
            body = body.child(note(
                roles::SMALL
                    .wrap(
                        breakable(&result_text(agent, text)),
                        if result.is_ok() { p.ink } else { p.warn },
                    )
                    .role("status"),
            ));
        } else if let Some(detail) = &agent.detail {
            body = body.child(note(
                roles::SMALL.wrap(breakable(detail), p.warn).role("status"),
            ));
        }
        if open {
            if paste {
                body = body.child(paste_notes(agent, p));
            }
            body = body.child(
                config_details(agent, &exe, p).key(format!("connect-details-{}", client.name())),
            );
        }
        body = body.child(super::widgets::hairline(p));
    }
    let add_all = push_button(
        if busy {
            "Checking..."
        } else {
            "Add to all installed"
        },
        "connect-all",
        ButtonVariant::Primary,
        p,
    )
    .button_disabled(
        busy || !s
            .connection
            .agents
            .iter()
            .any(|a| a.status == Status::NotAdded && a.client.adds_by_cli()),
    )
    .on_press(|s: &mut State| s.connect_agents(true, None));
    let recheck = push_button("Recheck", "connect-recheck", ButtonVariant::Neutral, p)
        .button_disabled(busy)
        .on_press(|s: &mut State| s.connect_agents(false, None));
    let show_more = push_button(
        if s.connection.show_all {
            "Hide other apps"
        } else {
            "Show all"
        },
        "connect-more",
        ButtonVariant::Ghost,
        p,
    )
    .on_press(|s: &mut State| s.connection.show_all = !s.connection.show_all);
    body.child(
        col()
            .key("connect-footer")
            .w_full()
            .min_w(0.0)
            .px(Space::X16)
            .pt(Space::X8)
            .pb(Space::X9)
            .gap(Space::X8)
            .child(
                row()
                    .flex_wrap()
                    .items_center()
                    .gap(Space::X8)
                    .child(add_all)
                    .child(recheck)
                    .children(missing.then_some(show_more)),
            )
            .child(roles::META.wrap(
                "Add to all installed adds Claude Code and Codex through their own commands. Other apps need a paste.",
                p.soft,
            )),
    )
}

/// Render fixtures never inspect or write the owner's client configurations.
pub fn scene(s: &mut State, name: &str) {
    assert!(super::isolated());
    s.connection.show_all = name == "settings-mcp-none";
    s.config.features.memory = false;
    s.connection.agents = Client::ALL
        .into_iter()
        .enumerate()
        .map(|(i, client)| Agent {
            client,
            path: s
                .store
                .root
                .join("fake-agents")
                .join(client.name())
                .join("config.json"),
            cli: None,
            status: if name == "settings-mcp-added" {
                Status::Added
            } else if name == "settings-mcp-none" || i == 4 {
                Status::NotInstalled
            } else if i == 0 {
                Status::Added
            } else {
                Status::NotAdded
            },
            detail: None,
        })
        .collect();
}

#[cfg(test)]
mod tests {
    use super::super::hex::settings::Page;
    use super::*;

    /// The synthetic mixed fixture rendered at one width, without discovering real client configs.
    fn connected_runtime(width: f32) -> rune::Runtime<State> {
        crate::test_paths::isolate();
        let mut state = State::new();
        state.open_hex();
        state.connection.busy = true;
        super::super::hex::settings::navigate(&mut state, Page::ConnectedApps, 0);
        state.connection.agents = Client::ALL
            .into_iter()
            .enumerate()
            .map(|(i, client)| Agent {
                client,
                path: state
                    .store
                    .root
                    .join("fake-agents")
                    .join(client.name())
                    .join("config.json"),
                cli: None,
                status: if i == 4 {
                    Status::NotInstalled
                } else if i == 0 {
                    Status::Added
                } else {
                    Status::NotAdded
                },
                detail: None,
            })
            .collect();
        state.connection.busy = false;
        let mut rt = rune::Runtime::with_text(
            state,
            crate::ui::view,
            (width, 1600.0),
            rune::Env::default(),
            rune::text::TextSystem::new(
                crate::ui::theme::fonts(),
                (crate::ui::theme::SANS, "Inter Variable"),
            ),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt
    }
    /// The installed fixture apps this platform lists, in page order.
    fn listed_clients() -> impl Iterator<Item = Client> {
        Client::ALL
            .into_iter()
            .take(4)
            .filter(|client| client.visible(cfg!(target_os = "linux")))
    }
    fn by_key<'a>(elements: &'a [rune::ElementInfo], key: &str) -> &'a rune::ElementInfo {
        elements
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing {key}"))
    }
    fn by_text<'a>(elements: &'a [rune::ElementInfo], text: &str) -> &'a rune::ElementInfo {
        elements
            .iter()
            .find(|e| e.text.as_deref() == Some(text))
            .unwrap_or_else(|| panic!("missing text {text}"))
    }
    /// The x where an element's glyphs start, inside its own padding.
    fn text_left(e: &rune::ElementInfo) -> f32 {
        e.rect[0] + e.inset[0]
    }
    fn redraw(rt: &mut rune::Runtime<State>) {
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }
    /// The texts on the page that hold a config path, a config entry or paste steps.
    fn config_texts(rt: &rune::Runtime<State>) -> Vec<String> {
        rt.elements()
            .iter()
            .filter(|e| !e.exiting)
            .filter_map(|e| e.text.as_deref())
            .map(|text| text.replace('\u{200b}', ""))
            .filter(|text| {
                [
                    "fake-agents",
                    "config.json",
                    "Config file:",
                    "Paste this inside",
                    "mcp",
                    "{",
                    "\"sidenote\"",
                ]
                .iter()
                .any(|part| text.contains(part))
            })
            .collect()
    }
    #[test]
    fn a_long_unbroken_path_gets_break_points_and_the_text_is_unchanged() {
        let path = format!("E:\\{}\\{}", "A".repeat(120), "b".repeat(50));
        let shown = breakable(&path);
        assert_eq!(shown.replace('\u{200b}', ""), path);
        assert!(
            shown
                .split(['\u{200b}', ' '])
                .all(|part| part.chars().count() <= 20)
        );
    }
    #[test]
    fn expanding_connected_apps_keeps_the_footer_and_details_stable() {
        if sidenote::core::CHANNEL == sidenote::core::Channel::Stable {
            return;
        }
        for width in [1320.0, 360.0] {
            let mut rt = connected_runtime(width);
            rt.enable_key_warnings();
            let footer = by_key(&rt.elements(), "connect-all").path.clone();
            for open in [true, false] {
                rt.update(|s, _| {
                    s.connection.client = Client::ClaudeCode;
                    s.connection.show_details = open;
                });
                rt.frame(0.1);
                let warnings = rt.key_warnings().unwrap();
                assert!(warnings.is_empty(), "{width} {open} {warnings:?}");
                assert_eq!(by_key(&rt.elements(), "connect-all").path, footer);
                assert_eq!(rt.find("connect-copy").is_some(), open);
            }
        }
    }
    #[test]
    fn connected_apps_share_one_left_edge_and_keep_the_footer_inside_the_card() {
        if sidenote::core::CHANNEL == sidenote::core::Channel::Stable {
            return;
        }
        for width in [1320.0, 360.0] {
            let mut rt = connected_runtime(width);
            rt.update(|s, _| {
                s.connection.client = Client::Cursor;
                s.connection.show_details = true;
            });
            redraw(&mut rt);
            let elements = rt.elements();
            let card = by_key(&elements, "mcp-connect");
            let intro = elements
                .iter()
                .find(|e| {
                    e.text
                        .as_deref()
                        .is_some_and(|t| t.starts_with("Connected apps can read your meetings"))
                })
                .expect("intro");
            let left = text_left(intro);
            let mut aligned: Vec<&rune::ElementInfo> = listed_clients()
                .map(|client| by_text(&elements, client.name()))
                .collect();
            aligned.push(
                elements
                    .iter()
                    .find(|e| {
                        e.text
                            .as_deref()
                            .is_some_and(|t| t.starts_with("Paste this inside"))
                    })
                    .expect("paste instruction"),
            );
            aligned.push(
                elements
                    .iter()
                    .find(|e| e.text.as_deref().is_some_and(|t| t.contains("fake-agents")))
                    .expect("paste path"),
            );
            let help = elements
                .iter()
                .find(|e| {
                    e.text
                        .as_deref()
                        .is_some_and(|t| t.starts_with("Add to all installed adds"))
                })
                .expect("footer help");
            aligned.push(help);
            for e in &aligned {
                assert!(
                    (text_left(e) - left).abs() <= 0.5,
                    "{:?} left edge {} vs intro {left} at {width}",
                    e.text,
                    text_left(e)
                );
                assert!(
                    e.rect[0] >= card.rect[0] - 0.5
                        && e.rect[0] + e.rect[2] <= card.rect[0] + card.rect[2] + 0.5,
                    "{:?} escapes the card at {width}",
                    e.text
                );
            }
            let add_all = by_key(&elements, "connect-all");
            assert!(
                (add_all.rect[0] - left).abs() <= 0.5,
                "footer left edge {} vs intro {left} at {width}",
                add_all.rect[0]
            );
            let inner_left = card.rect[0] + Space::X16;
            let inner_right = card.rect[0] + card.rect[2] - Space::X16;
            for key in ["connect-all", "connect-recheck", "connect-more"] {
                let e = by_key(&elements, key);
                assert!(
                    e.rect[0] >= inner_left - 0.5 && e.rect[0] + e.rect[2] <= inner_right + 0.5,
                    "{key} escapes the card padding at {width}"
                );
            }
            assert!(
                help.rect[0] >= inner_left - 0.5
                    && help.rect[0] + help.rect[2] <= inner_right + 0.5,
                "footer help escapes the card padding at {width}"
            );
        }
    }
    #[test]
    fn show_all_is_offered_only_when_it_reveals_an_app() {
        if sidenote::core::CHANNEL == sidenote::core::Channel::Stable {
            return;
        }
        let mut rt = connected_runtime(1320.0);
        let hidden = Client::ALL[4].name();
        let listed = |rt: &rune::Runtime<State>| {
            rt.elements()
                .iter()
                .any(|e| e.text.as_deref() == Some(hidden))
        };
        assert!(rt.find("connect-more").is_some() && !listed(&rt));
        rt.update(|s, _| s.connection.show_all = true);
        rt.frame(0.1);
        assert!(rt.find("connect-more").is_some() && listed(&rt));
        rt.update(|s, _| {
            for agent in &mut s.connection.agents {
                agent.status = Status::Added;
            }
        });
        rt.settle_all();
        rt.frame(0.1);
        assert!(rt.find("connect-more").is_none() && listed(&rt));
    }
    #[test]
    fn an_added_app_shows_its_status_once_without_a_disabled_button() {
        if sidenote::core::CHANNEL == sidenote::core::Channel::Stable {
            return;
        }
        let rt = connected_runtime(1320.0);
        let elements = rt.elements();
        assert_eq!(
            elements
                .iter()
                .filter(|e| e.text.as_deref() == Some("Added"))
                .count(),
            1
        );
        assert!(
            elements
                .iter()
                .all(|e| e.key.as_deref() != Some("connect-Claude Code-add"))
        );
        assert!(
            elements
                .iter()
                .all(|e| e.text.as_deref() != Some("Added \u{2713}"))
        );
        let row = by_key(&elements, "connect-Claude Code");
        assert_eq!(row.expanded, Some(false));
        let names = format!(
            "{} {}",
            row.label.as_deref().unwrap_or_default(),
            row.accessible_name.as_deref().unwrap_or_default()
        );
        assert!(names.contains("Show config for Claude Code"), "{names}");
        assert!(
            elements
                .iter()
                .filter(|e| e.path.contains("connect-Claude Code"))
                .all(|e| !e.disabled),
            "the added row has a disabled control"
        );
    }
    #[test]
    fn an_open_row_shows_its_config_above_the_next_app_and_closes_again() {
        if sidenote::core::CHANNEL == sidenote::core::Channel::Stable {
            return;
        }
        let mut rt = connected_runtime(1320.0);
        let press = |rt: &mut rune::Runtime<State>| {
            let rect = by_key(&rt.elements(), "connect-Claude Code").rect;
            let (x, y) = (rect[0] + 40.0, rect[1] + rect[3] / 2.0);
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
        };
        press(&mut rt);
        let elements = rt.elements();
        let open = by_key(&elements, "connect-Claude Code");
        let copy = by_key(&elements, "connect-copy");
        let next = listed_clients().nth(1).unwrap();
        let next = by_key(&elements, &format!("connect-{}", next.name()));
        assert_eq!(open.expanded, Some(true));
        assert!(copy.rect[1] >= open.rect[1] + open.rect[3] && copy.rect[1] < next.rect[1]);
        press(&mut rt);
        let elements = rt.elements();
        assert_eq!(
            by_key(&elements, "connect-Claude Code").expanded,
            Some(false)
        );
        assert!(
            elements
                .iter()
                .all(|e| e.key.as_deref() != Some("connect-copy"))
        );
    }
    #[test]
    fn config_text_shows_only_for_the_open_app() {
        if sidenote::core::CHANNEL == sidenote::core::Channel::Stable {
            return;
        }
        for width in [1320.0, 360.0] {
            let _scoped = crate::test_paths::scoped();
            let mut rt = connected_runtime(width);
            assert_eq!(config_texts(&rt), Vec::<String>::new(), "{width}");
            for client in listed_clients() {
                rt.update(|s, _| {
                    s.connection.client = client;
                    s.connection.show_details = true;
                });
                redraw(&mut rt);
                let elements = rt.elements();
                for other in listed_clients() {
                    assert_eq!(
                        by_key(&elements, &format!("connect-{}", other.name())).expanded,
                        Some(other == client),
                        "{width}"
                    );
                }
                let texts = config_texts(&rt);
                let paths: Vec<_> = texts.iter().filter(|t| t.contains("fake-agents")).collect();
                let folder = std::path::Path::new("fake-agents").join(client.name());
                assert_eq!(paths.len(), 1, "{width} {texts:?}");
                assert!(
                    paths[0].contains(&folder.display().to_string()),
                    "{width} {texts:?}"
                );
                let steps = texts.iter().any(|t| t.contains("Paste this inside"));
                assert_eq!(steps, !client.adds_by_cli());
            }
            rt.update(|s, _| s.connection.show_details = false);
            redraw(&mut rt);
            assert_eq!(config_texts(&rt), Vec::<String>::new(), "{width}");
        }
    }
    #[test]
    fn results_and_errors_stay_visible_on_closed_rows_without_the_paste_steps() {
        if sidenote::core::CHANNEL == sidenote::core::Channel::Stable {
            return;
        }
        let _scoped = crate::test_paths::scoped();
        let mut rt = connected_runtime(1320.0);
        rt.update(|s, _| {
            let connection = &mut s.connection;
            for agent in &mut connection.agents {
                match agent.client {
                    Client::Cursor => {
                        let refused = agent.add(std::path::Path::new("sidenote"));
                        assert!(refused.as_ref().unwrap_err().contains("fake-agents"));
                        connection.results.push((agent.client, refused));
                    }
                    Client::Codex => connection
                        .results
                        .push((agent.client, Ok("Added to Codex.".into()))),
                    Client::ClaudeCode => agent.detail = Some("Could not read config.".into()),
                    _ => {}
                }
            }
        });
        redraw(&mut rt);
        let shown: Vec<String> = rt
            .elements()
            .iter()
            .filter(|e| e.role == "status")
            .filter_map(|e| e.text.as_deref())
            .map(|text| text.replace('\u{200b}', ""))
            .collect();
        for text in [
            "Needs a paste: Sidenote does not edit Cursor's config.",
            "Added to Codex.",
            "Could not read config.",
        ] {
            assert!(shown.iter().any(|s| s == text), "missing {text}: {shown:?}");
        }
        assert_eq!(config_texts(&rt), Vec::<String>::new());
    }
    #[test]
    fn the_keyboard_opens_and_closes_an_app_and_screen_readers_hear_it() {
        if sidenote::core::CHANNEL == sidenote::core::Channel::Stable {
            return;
        }
        let _scoped = crate::test_paths::scoped();
        let mut rt = connected_runtime(1320.0);
        rt.update(|_, tx| tx.focus("connect-Cursor", true));
        redraw(&mut rt);
        let expanded = |rt: &rune::Runtime<State>| {
            rt.accessibility_tree()
                .nodes
                .iter()
                .find(|(_, node)| node.author_id() == Some("connect-Cursor"))
                .and_then(|(_, node)| node.is_expanded())
        };
        assert_eq!(expanded(&rt), Some(false));
        for (key, open) in [
            (rune::Key::Enter, true),
            (rune::Key::Enter, false),
            (rune::Key::Text(" ".into()), true),
        ] {
            let row = by_key(&rt.elements(), "connect-Cursor").clone();
            assert!(row.focused && row.focusable && row.role == "button");
            rt.key(key.into());
            redraw(&mut rt);
            assert_eq!(expanded(&rt), Some(open));
            assert_eq!(!config_texts(&rt).is_empty(), open);
        }
    }
}
