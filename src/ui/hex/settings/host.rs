use super::{DRAWER_AT, State, card as settings_card, roles, row_field_kit};
use crate::ui::{
    cards::{settings_copy, settings_row},
    kit::{
        segmented::{SegmentedVariant, segment, segment_label, segmented_track},
        tokens::Space,
    },
    theme::Palette,
    widgets::action,
};
use rune::{Color, El, TextEdit, Waker, col, row};
use rune_kit::{Kit, TextInput};
use sidenote::core::speech_host::{self, Host, Monitor, Status, WorkMode};

const MISSING_MODEL: &str = "The host needs the model anuvani-lid-int8 to tell languages apart. Until it has it, no meeting audio is sent if you chose more than one language under Languages you speak.";

#[derive(Default)]
pub(super) struct Form {
    loaded: bool,
    upload: bool,
    url: TextEdit,
    token: TextEdit,
    recipient: Option<String>,
    monitor: Option<Monitor>,
    status: Status,
    mode: WorkMode,
    progress: String,
    progress_at: Option<std::time::Instant>,
    error: Option<String>,
}

impl Form {
    fn activate(&mut self, host: Host, wake: Waker) -> Result<(), String> {
        self.monitor = None;
        self.recipient = Some(host.recipient().into());
        self.status = Status::Checking;
        self.upload = host.upload_enabled();
        if self.mode != WorkMode::ThisDevice {
            self.monitor = Some(host.monitor(move || wake())?);
        }
        Ok(())
    }

    fn save(&mut self, wake: Waker, upload: bool) -> Result<(), String> {
        let host = self.save_record(&speech_host::settings_path()?, upload)?;
        self.activate(host, wake)
    }

    fn save_record(&mut self, path: &std::path::Path, upload: bool) -> Result<Host, String> {
        let token = self.token.text.trim().as_bytes();
        let host = if upload {
            Host::save_with_upload_consent(path, &self.url.text, token)?
        } else {
            Host::save_and_consent(path, &self.url.text, token)?
        };
        self.url = TextEdit::new(host.recipient());
        self.token.clear();
        Ok(host)
    }

    fn stop_uploads(&mut self, wake: Waker) -> Result<(), String> {
        let path = speech_host::settings_path()?;
        let host = Host::load(&path)?.ok_or("No speech host is saved.")?;
        self.activate(host.stop_audio_uploads(&path)?, wake)
    }

    fn mode(&mut self, mode: WorkMode, wake: Waker) -> Result<(), String> {
        if self.mode == mode {
            return Ok(());
        }
        let path = speech_host::settings_path()?;
        mode.save(&path)
            .map_err(|_| "Could not save the speech work location.")?;
        self.mode = mode;
        self.progress.clear();
        if let Some(host) = Host::load(&path)? {
            self.activate(host, wake)?;
        }
        Ok(())
    }

    fn clear(&mut self) -> Result<(), String> {
        speech_host::clear(&speech_host::settings_path()?, &mut self.monitor)?;
        *self = Self {
            loaded: true,
            mode: self.mode,
            ..Self::default()
        };
        self.token.set_secure(true);
        Ok(())
    }
}

/// A saved host that is ready but has no language model, with uploads on.
pub(super) fn missing_model_scene(s: &mut State) {
    let form = &mut s.hex.shell.speech_host;
    *form = Form {
        loaded: true,
        upload: true,
        url: TextEdit::new("https://host.example"),
        recipient: Some("https://host.example".into()),
        monitor: Some(Monitor::idle()),
        status: Status::NoLanguageModel,
        mode: WorkMode::Auto,
        ..Form::default()
    };
    form.token.set_secure(true);
}

pub(super) fn tick(s: &mut State, speech: bool) -> bool {
    let form = &mut s.hex.shell.speech_host;
    if !form.loaded
        && let Some(wake) = s.waker.clone()
    {
        form.loaded = true;
        form.token.set_secure(true);
        let result = speech_host::settings_path().and_then(|path| {
            form.mode = WorkMode::load(&path)
                .map_err(|_| "Could not load the speech work location.")?
                .0;
            Host::load(&path)
        });
        form.error = result
            .and_then(|host| {
                if let Some(host) = host {
                    form.url = TextEdit::new(host.recipient());
                    form.activate(host, wake)?;
                }
                Ok(())
            })
            .err();
        return true;
    }
    if let Some(status) = form.monitor.as_ref().and_then(Monitor::take_status) {
        form.status = status;
        return true;
    }
    if speech
        && form
            .progress_at
            .is_none_or(|at| at.elapsed().as_secs() >= 1)
    {
        form.progress_at = Some(std::time::Instant::now());
        let progress = speech_host::settings_path()
            .map(|path| speech_host::progress(&path))
            .unwrap_or_default();
        if progress != form.progress {
            form.progress = progress;
            return true;
        }
    }
    false
}

fn host_status(status: Status, p: Palette) -> (&'static str, Color) {
    match status {
        Status::Checking => ("Checking host", p.soft),
        Status::Ready => ("Host ready", p.soft),
        Status::Loaded => ("Host ready, speech runtime loaded", p.soft),
        Status::NoLanguageModel => ("Host ready, language model missing", p.warn),
        Status::Rejected => ("Token rejected", p.danger),
        Status::Unavailable => ("Host speech runtime unavailable", p.warn),
        Status::Amber => ("Host missed one check", p.warn),
        Status::Away => ("Host away", p.danger),
    }
}

pub(super) fn card(s: &State, k: &Kit, p: Palette) -> El {
    let form = &s.hex.shell.speech_host;
    let (status, color) = match (form.recipient.as_ref(), form.monitor.as_ref()) {
        (None, _) => ("Status checks off", p.soft),
        (Some(_), None) => ("Status check unavailable", p.warn),
        _ => host_status(form.status, p),
    };
    let status = match &form.recipient {
        Some(recipient) => format!("{status} ({recipient})"),
        None => status.into(),
    };
    let narrow = s.app_w.get() < DRAWER_AT;
    let mut segments = Vec::new();
    for (index, (mode, label, key)) in [
        (WorkMode::Auto, "Auto", "speech-host-mode-auto"),
        (WorkMode::HostOnly, "Host only", "speech-host-mode-host"),
        (
            WorkMode::ThisDevice,
            "This device",
            "speech-host-mode-device",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let selected = form.mode == mode;
        segments.push(
            segment(
                "speech-host-mode",
                segment_label(label, selected, SegmentedVariant::Regular, p),
                None,
                selected,
                SegmentedVariant::Regular,
                p,
            )
            .key(key)
            .label(label)
            .position_in_set(index + 1, 3)
            .focus_selected(selected)
            .focus_ring(2.0, 1.0, p.accent)
            .hover(p.button_hover)
            .on_press(move |s: &mut State| {
                if let Some(wake) = s.waker.clone() {
                    let form = &mut s.hex.shell.speech_host;
                    form.error = form.mode(mode, wake).err();
                }
            }),
        );
    }
    let work = segmented_track(segments, SegmentedVariant::Regular, p)
        .key("speech-host-mode")
        .label("Do the work on");
    let mode_row = settings_row(true)
        .key("speech-host-mode-row")
        .child(settings_copy("Do the work on", p))
        .child(work);
    let status_line = if form.mode == WorkMode::ThisDevice {
        "Speech runs on this device".to_string()
    } else {
        status
    };
    let missing_model = form.mode != WorkMode::ThisDevice && form.status == Status::NoLanguageModel;
    let url_input = TextInput::new(&form.url)
        .label("Host address")
        .placeholder("https://host.example")
        .on_edit(|s: &mut State| &mut s.hex.shell.speech_host.url)
        .build(&row_field_kit(k, p))
        .key("speech-host-url");
    let url_input = if narrow {
        url_input.w_full().min_w(Space::X0)
    } else {
        url_input.w(220.0)
    };
    let host_row = settings_row(true)
        .key("speech-host-address-row")
        .child(
            settings_copy("Host address", p)
                .child(
                    roles::META
                        .wrap(status_line, color)
                        .role("status")
                        .key("speech-host-status"),
                )
                .children(missing_model.then(|| {
                    roles::META
                        .wrap(MISSING_MODEL, p.soft)
                        .role("status")
                        .key("speech-host-missing-model")
                })),
        )
        .child(url_input);
    let token_input = TextInput::new(&form.token)
        .secure()
        .label("Device token")
        .on_edit(|s: &mut State| &mut s.hex.shell.speech_host.token)
        .build(&row_field_kit(k, p))
        .key("speech-host-token");
    let token_input = if narrow {
        token_input.w_full().min_w(Space::X0)
    } else {
        token_input.w(220.0)
    };
    let token_row = settings_row(true)
        .key("speech-host-token-row")
        .child(settings_copy("Device token", p))
        .child(token_input);
    let mut footer = col()
        .w_full()
        .px(Space::X16)
        .pb(Space::X14)
        .gap(Space::X8)
        .child(roles::SMALL.wrap(
            if form.mode == WorkMode::ThisDevice {
                "This device sends no audio or status checks to the speech host."
            } else if form.upload {
                "Audio uploads are on for the saved host. Sidenote sends audio windows from new meetings and the device token when the host is ready."
            } else {
                "Allow audio uploads to send audio windows from new meetings and the device token to the HTTPS host above when it is ready. Status checks start when Sidenote opens."
            },
            p.soft,
        ))
        .child(row().gap(Space::X8).flex_wrap()
            .child(action("Allow status checks", p).key("speech-host-save").on_press(|s: &mut State| {
                if let Some(wake) = s.waker.clone() {
                    let form = &mut s.hex.shell.speech_host;
                    form.error = form.save(wake, false).err();
                }
            }))
            .child(action(
                if form.upload { "Stop audio uploads" } else { "Allow audio uploads" }, p
            ).key("speech-host-upload").on_press(|s: &mut State| {
                if let Some(wake) = s.waker.clone() {
                    let form = &mut s.hex.shell.speech_host;
                    form.error = if form.upload { form.stop_uploads(wake) } else { form.save(wake, true) }.err();
                }
            }))
            .child(action("Clear host", p).key("speech-host-clear").on_press(|s: &mut State| {
                if s.waker.is_some() {
                    let form = &mut s.hex.shell.speech_host;
                    form.error = form.clear().err();
                }
            })));
    if !form.progress.is_empty() {
        footer = footer.child(roles::SMALL.wrap(&form.progress, p.soft).role("status"));
    }
    if let Some(error) = &form.error {
        footer = footer.child(roles::SMALL.wrap(error, p.warn).role("alert"));
    }
    let body = col()
        .w_full()
        .child(mode_row)
        .child(host_row)
        .child(token_row)
        .child(footer);
    settings_card("Speech host", body, p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_clears_token_input() {
        let dir = tempfile::tempdir().unwrap();
        let mut form = Form {
            url: TextEdit::new("https://host.example"),
            token: TextEdit::new("synthetic-token"),
            ..Form::default()
        };
        form.token.set_secure(true);
        form.token.focused = true;
        form.save_record(&dir.path().join("host.dpapi"), false)
            .unwrap();
        assert!(form.token.text.is_empty() && form.token.focused);
    }

    #[test]
    fn status_says_only_what_the_host_reported() {
        let p = crate::ui::theme::palette(false);
        for (status, text) in [
            (Status::Ready, "Host ready"),
            (Status::Loaded, "Host ready, speech runtime loaded"),
            (
                Status::NoLanguageModel,
                "Host ready, language model missing",
            ),
        ] {
            assert_eq!(host_status(status, p).0, text);
        }
    }

    #[test]
    fn a_missing_language_model_explains_what_stays_on_this_device() {
        crate::test_paths::isolate();
        for (status, mode, shown) in [
            (Status::NoLanguageModel, WorkMode::Auto, true),
            (Status::NoLanguageModel, WorkMode::HostOnly, true),
            (Status::NoLanguageModel, WorkMode::ThisDevice, false),
            (Status::Ready, WorkMode::Auto, false),
        ] {
            let mut s = State::new();
            s.open_hex();
            super::super::navigate(&mut s, super::super::Page::Hex, 0);
            let form = &mut s.hex.shell.speech_host;
            form.loaded = true;
            form.recipient = Some("https://host.example".into());
            form.status = status;
            form.mode = mode;
            let mut rt = super::super::tests::settings_runtime(s, (1320.0, 1600.0));
            rt.settle_all();
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
            assert_eq!(
                rt.elements()
                    .iter()
                    .any(|element| element.text.as_deref() == Some(MISSING_MODEL)),
                shown,
                "{status:?}"
            );
        }
    }

    #[test]
    fn speech_host_mode_exposes_selected_state_visible_labels_and_a_masked_token() {
        crate::test_paths::isolate();
        let mut s = State::new();
        s.open_hex();
        super::super::navigate(&mut s, super::super::Page::Hex, 0);
        s.hex.shell.speech_host.loaded = true;
        s.hex.shell.speech_host.token = TextEdit::new("synthetic-token");
        s.hex.shell.speech_host.token.set_secure(true);
        let mut rt = super::super::tests::settings_runtime(s, (1320.0, 1600.0));
        rt.settle_all();
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let by_key = |key: &str| {
            elements
                .iter()
                .find(|element| element.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing {key}"))
                .clone()
        };
        for (key, label, selected) in [
            ("speech-host-mode-auto", "Auto", true),
            ("speech-host-mode-host", "Host only", false),
            ("speech-host-mode-device", "This device", false),
        ] {
            let segment = by_key(key);
            assert_eq!(segment.role, "radio", "{key}");
            assert_eq!(segment.label.as_deref(), Some(label), "{key}");
            assert_eq!(segment.item_selected, selected, "{key}");
        }
        for label in ["Host address", "Device token"] {
            assert!(
                elements
                    .iter()
                    .any(|element| element.text.as_deref() == Some(label)),
                "visible label {label}"
            );
        }
        let url = format!("{}/", by_key("speech-host-url").path);
        assert!(
            elements.iter().any(|element| element.path.starts_with(&url)
                && element.label.as_deref() == Some("Host address")),
            "the address editor carries its name"
        );
        let inside = format!("{}/", by_key("speech-host-token").path);
        assert!(
            !elements.iter().any(|element| {
                element.path.starts_with(&inside)
                    && element
                        .text
                        .as_deref()
                        .is_some_and(|text| text.contains("synthetic-token"))
            }),
            "the token is shown masked"
        );
        assert!(rt.state.hex.shell.speech_host.token.is_secure());
        assert!(
            !elements.iter().any(|element| element
                .text
                .as_deref()
                .is_some_and(|text| text.contains("(selected)"))),
            "no option is marked in its text"
        );
    }
}
