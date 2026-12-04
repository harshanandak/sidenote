use super::{State, roles};
use crate::ui::{
    Tx,
    ask::{PickerPage, picker_model_row},
    theme::Palette,
    widgets::{self, ButtonRole},
};
use rune::{El, col, row};
use sidenote::core::provider::{
    LOCAL_URL, Settings,
    local_models::{self, Endpoint, Failure},
};
use std::{
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
};

pub(in crate::ui) const FOCUS_KEY: &str = "ask-model-picker-local-retry";

struct Probe {
    endpoint: Endpoint,
    generation: u64,
    result: Receiver<Result<Vec<String>, Failure>>,
}

#[derive(Default)]
pub(in crate::ui) struct LocalPicker {
    endpoint: Option<Endpoint>,
    reachable: bool,
    models: Vec<String>,
    pending: Option<Probe>,
    generation: u64,
}

impl LocalPicker {
    /// Invalidate on every exit from the Local pane, including a switch to another agent.
    pub(in crate::ui) fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    fn start(&mut self, endpoint: Endpoint) -> Option<Sender<Result<Vec<String>, Failure>>> {
        if self.pending.is_some() {
            return None;
        }
        let (send, result) = mpsc::channel();
        self.pending = Some(Probe {
            endpoint,
            generation: self.generation,
            result,
        });
        Some(send)
    }

    fn complete(&mut self, endpoint: &Endpoint, visible: bool) -> Option<bool> {
        let probe = self.pending.as_ref()?;
        let current = visible && &probe.endpoint == endpoint && probe.generation == self.generation;
        let result = match probe.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err(Failure::Unreachable),
            Err(TryRecvError::Empty) => {
                if !current && probe.generation == self.generation {
                    self.invalidate();
                }
                return None;
            }
        };
        self.pending = None;
        if current {
            if self.endpoint.as_ref() != Some(endpoint) {
                self.endpoint = Some(endpoint.clone());
                self.models.clear();
            }
            self.reachable = result.is_ok();
            if let Ok(models) = result {
                self.models = models;
            }
        }
        Some(current)
    }
}

fn endpoint(settings: &Settings) -> Endpoint {
    Endpoint::local(&settings.base_url)
        .or_else(|| Endpoint::local(LOCAL_URL))
        .expect("the built-in Local URL is loopback")
}

pub(in crate::ui) fn configured(s: &State) -> bool {
    let settings = &s.ask_settings.connection.settings;
    settings.enabled && settings.endpoint().is_ok() && Endpoint::local(&settings.base_url).is_some()
}

pub(in crate::ui) fn agent_detail(s: &State) -> &'static str {
    let picker = &s.ask_settings.local_picker;
    if picker.pending.is_some() {
        return "checking\u{2026}";
    }
    if !picker.reachable
        || picker.endpoint.as_ref() != Some(&endpoint(&s.ask_settings.connection.settings))
    {
        return "offline";
    }
    if picker.models.is_empty() {
        "no models"
    } else {
        "service found"
    }
}

pub(in crate::ui) fn rows(s: &State, p: Palette) -> Vec<El> {
    let settings = &s.ask_settings.connection.settings;
    let endpoint = endpoint(settings);
    let picker = &s.ask_settings.local_picker;
    let matching = picker.endpoint.as_ref() == Some(&endpoint);
    let busy = picker.pending.is_some();
    let models = if matching { &picker.models[..] } else { &[] };
    let reachable = matching && picker.reachable;
    let configured = configured(s);
    let current = (reachable && !busy && configured).then_some(settings.model.as_str());
    let (status, detail) = match (busy, reachable, models.is_empty(), configured) {
        (true, _, _, _) => ("Looking for local models\u{2026}", ""),
        (_, true, true, _) => ("No local models are available.", ""),
        (_, true, false, true) => ("Local service found.", "Manage Local models in Settings."),
        (_, true, false, false) => (
            "Local service found.",
            "Enable Local Ask in Settings to use it.",
        ),
        _ => (
            "Offline",
            "Start the Local service, then try again. Choose Auto to return to your configured default.",
        ),
    };
    let retry_label = if busy {
        "Checking\u{2026}"
    } else {
        "Try again"
    };
    let retry_button = widgets::button(retry_label, FOCUS_KEY, ButtonRole::Secondary, p);
    let retry_button = if busy {
        retry_button.disabled(true).focusable(false)
    } else {
        retry_button.on_press_tx(retry)
    };
    let auto = widgets::button(
        "Use Auto",
        "ask-model-picker-use-auto",
        ButtonRole::Secondary,
        p,
    )
    .on_press_tx(|s: &mut State, tx| {
        s.choose_ask_default();
        tx.focus_when_shown("ask-input", tx.by_keys());
    });
    let color = if !busy && !reachable { p.warn } else { p.ink };
    let panel = col()
        .gap(5.0)
        .padding(8.0)
        .radius(6.0)
        .fill(p.chip)
        .child(roles::META.wrap(status, color).role("status"))
        .children((!detail.is_empty()).then(|| roles::META.wrap(detail, p.faint)))
        .child(row().gap(6.0).child(retry_button).child(auto));
    let mut rows = vec![panel];
    if configured {
        rows.push(
            widgets::menu_row("Connection settings", p, None, None, None)
                .key("ask-model-picker-local-settings")
                .on_press(|s: &mut State| {
                    s.ask_settings.local_picker.invalidate();
                    s.runner_open = false;
                    s.open_connection_settings();
                }),
        );
    }
    let names = if !reachable && models.is_empty() {
        vec!["Local large (30B)", "Local small (8B)"]
    } else {
        models.iter().map(String::as_str).collect()
    };
    rows.extend(names.into_iter().enumerate().map(|(index, name)| {
        let chosen = current == Some(name);
        picker_model_row(name, p, chosen)
            .key(format!("ask-local-model-{index}"))
            .focusable(false)
            .disabled(!chosen)
            .layer_opacity(if chosen { 1.0 } else { 0.5 })
    }));
    rows
}

pub(in crate::ui) fn retry(s: &mut State, _: &mut Tx) {
    let endpoint = endpoint(&s.ask_settings.connection.settings);
    let Some(send) = s.ask_settings.local_picker.start(endpoint.clone()) else {
        return;
    };
    let waker = s.waker.clone();
    thread::spawn(move || {
        let _ = send.send(local_models::probe(&endpoint));
        if let Some(wake) = waker {
            wake();
        }
    });
}

pub(in crate::ui) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    if s.ask_settings.local_picker.pending.is_none() {
        return false;
    }
    let visible = s.runner_open
        && matches!(s.ask_settings.picker_page, PickerPage::Models("Local"))
        && (!s.ask_settings.connection.settings.enabled || configured(s));
    let endpoint = endpoint(&s.ask_settings.connection.settings);
    let result = s.ask_settings.local_picker.complete(&endpoint, visible);
    if result == Some(true) {
        tx.focus_when_shown(FOCUS_KEY, tx.by_keys());
    }
    result.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::isolated_process;
    use rune::TextEdit;

    #[test]
    fn use_auto_clears_only_the_transient_choice_and_rejects_late_results() {
        let name = "ui::ask_settings::local_picker::tests::use_auto_clears_only_the_transient_choice_and_rejects_late_results";
        if isolated_process::run("SIDENOTE_LOCAL_PICKER_TEST", name, |_| {}) {
            return;
        }
        let mut state = State::new();
        let settings = Settings::openrouter();
        state.ask_settings.connection.settings = settings.clone();
        state.question = TextEdit::new("Synthetic draft");
        state.runner_open = true;
        state.ask_settings.picker_page = PickerPage::Models("Local");
        let local = endpoint(&settings);
        assert_eq!(Some(local.clone()), Endpoint::local(LOCAL_URL));
        let send = state
            .ask_settings
            .local_picker
            .start(local.clone())
            .unwrap();
        send.send(Ok(vec!["synthetic-model".into()])).unwrap();
        assert!(poll(&mut state, &mut Tx::default()));
        assert_eq!(state.ask_settings.connection.settings, settings);
        for live in [false, true] {
            state.runner_open = true;
            let ask = &mut state.ask_settings;
            ask.recording = live;
            ask.live_all = true;
            let choice = Some(("synthetic-runner".into(), None));
            if live {
                ask.meeting_override = choice;
            } else {
                ask.pick = choice;
            }
            let send = ask.local_picker.start(local.clone()).unwrap();
            let effort = state.ask_thinking();
            state.choose_ask_default();
            send.send(Ok(vec![])).unwrap();
            assert!(poll(&mut state, &mut Tx::default()));
            let ask = &state.ask_settings;
            assert!(ask.pick.is_none() && ask.meeting_override.is_none());
            assert!(ask.live_all && !state.runner_open);
            assert_eq!(state.ask_thinking(), effort);
            assert_eq!(ask.local_picker.models, ["synthetic-model"]);
        }
        assert_eq!(state.question.text, "Synthetic draft");
        assert_eq!(state.ask_settings.connection.settings, settings);
        isolated_process::acknowledge_pass();
    }

    #[test]
    fn retry_checks_once_and_keeps_stale_metadata_for_the_same_endpoint() {
        let mut picker = LocalPicker::default();
        let local = Endpoint::local(LOCAL_URL).unwrap();
        let other = Endpoint::local("http://127.0.0.1:14001/v1").unwrap();
        let send = picker.start(local.clone()).unwrap();
        assert!(picker.start(local.clone()).is_none());
        assert_eq!(picker.complete(&local, true), None);
        send.send(Ok(vec!["synthetic-model".into()])).unwrap();
        assert_eq!(picker.complete(&local, true), Some(true));
        assert!(picker.reachable);
        for failure in [Failure::Unreachable, Failure::Incompatible] {
            let send = picker.start(local.clone()).unwrap();
            send.send(Err(failure)).unwrap();
            assert_eq!(picker.complete(&local, true), Some(true));
            assert!(!picker.reachable);
            assert_eq!(picker.models, ["synthetic-model"]);
        }
        let send = picker.start(local.clone()).unwrap();
        send.send(Ok(vec![])).unwrap();
        assert_eq!(picker.complete(&other, true), Some(false));
        let send = picker.start(other.clone()).unwrap();
        send.send(Ok(vec![])).unwrap();
        assert_eq!(picker.complete(&other, true), Some(true));
        assert!(picker.reachable && picker.models.is_empty());
    }
}
