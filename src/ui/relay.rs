use super::{
    Event, State,
    cards::{copy_column, icon_tile, row_shell},
    hex::settings::{card, group_highlight, row_icon},
    list::flat,
    roles,
    theme::Palette,
    widgets::ButtonDisabled,
};
use rune::{El, TextEdit, Tx, col, row};
use rune_kit::{Kit, TextInput};
use sidenote::core::relay_preview::{
    self as core, Conflict, Presence,
    pairing::{PairedDevice, Pairing, Update},
};
use sidenote_sync::pairing::SecretCode;
use std::time::{Duration, Instant, SystemTime};

/// An offline device older than this gets the lost-device warning (owner default, 18 Nov).
const LOST_AFTER: Duration = Duration::from_secs(14 * 24 * 60 * 60);
const NO_PEERS: &str = "No other devices yet. Choose \"Show a pairing code\" here, then enter the code on the other device.";

#[derive(Default)]
pub struct RelayUi {
    pub fixture: bool,
    pub operational: core::operations::Operational,
    pub status_checked: Option<Instant>,
    job: Option<Pairing>,
    generation: u64,
    pub code: Option<SecretCode>,
    pub expires: Option<Instant>,
    shown_secs: u64,
    pub confirmation: Option<(u64, String, String, String)>,
    pub join: TextEdit,
    pub join_open: bool,
    pub peers: Vec<PairedDevice>,
    pub conflicts: Vec<Conflict>,
    pub resolutions: Vec<core::Resolution>,
    pub error: Option<String>,
    pub waiting: bool,
}

impl RelayUi {
    /// A pairing job is open; renaming waits because the confirmation screen shows names.
    pub fn pairing_busy(&self) -> bool {
        self.job.is_some()
    }
}

fn button(label: &str, key: impl Into<String>, p: Palette) -> El {
    super::widgets::button(label, &key.into(), super::widgets::ButtonRole::Secondary, p)
}

fn primary_button(label: &str, key: &str, p: Palette) -> El {
    super::widgets::button(label, key, super::widgets::ButtonRole::Primary, p)
}

fn complete_code(text: &str) -> bool {
    text.bytes().filter(|b| b.is_ascii_digit()).count() == 8
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_whitespace())
}

fn group_code(edit: &mut TextEdit) {
    let digit_position = |index: usize| {
        edit.text
            .char_indices()
            .take_while(|(i, _)| *i < index)
            .filter(|(_, c)| c.is_ascii_digit())
            .count()
            .min(8)
    };
    let (anchor, focus) = (digit_position(edit.anchor), digit_position(edit.focus));
    let digits = SecretCode::new(
        edit.text
            .chars()
            .filter(char::is_ascii_digit)
            .take(8)
            .collect(),
    );
    let grouped = if digits.len() > 4 {
        format!("{} {}", &digits[..4], &digits[4..])
    } else {
        digits.to_string()
    };
    if grouped != edit.text {
        edit.replace_text(grouped);
        edit.anchor = anchor + usize::from(anchor > 4);
        edit.focus = focus + usize::from(focus > 4);
    }
}

fn human_time(at: &str) -> String {
    human_time_at(at, chrono::Local::now())
}

fn human_time_at(at: &str, now: chrono::DateTime<chrono::Local>) -> String {
    let Ok(time) = chrono::DateTime::parse_from_rfc3339(at) else {
        return "Time not recorded".into();
    };
    let time = time.with_timezone(&chrono::Local);
    let day = match now
        .date_naive()
        .signed_duration_since(time.date_naive())
        .num_days()
    {
        0 => "today".into(),
        1 => "yesterday".into(),
        _ => time.format("%-d %b %Y").to_string(),
    };
    format!("{day}, {}", time.format("%H:%M"))
}

fn presence_text(presence: Presence) -> &'static str {
    match presence {
        Presence::Online => "Connected",
        Presence::Offline(_) => "Offline",
        Presence::Unknown => "Not known",
    }
}

fn peer_help(peer: &PairedDevice, now: chrono::DateTime<chrono::Local>) -> String {
    if peer.unconfirmed {
        "Pairing not confirmed".into()
    } else if peer.local {
        "Other devices show this name.".into()
    } else {
        match peer.presence {
            Presence::Online | Presence::Unknown => "Paired for relay sync.".into(),
            Presence::Offline(None) => "Not seen yet".into(),
            Presence::Offline(Some(at)) => {
                let at = chrono::DateTime::<chrono::Local>::from(at).to_rfc3339();
                format!("Seen {}", human_time_at(&at, now))
            }
        }
    }
}

fn seconds_left(expires: Instant, now: Instant) -> u64 {
    let left = expires.saturating_duration_since(now);
    left.as_secs() + u64::from(left.subsec_nanos() > 0)
}

fn expires_label(expires: Instant, now: Instant) -> String {
    let secs = seconds_left(expires, now);
    let mins = secs / 60;
    let rem = secs % 60;
    format!("Expires in {mins}:{rem:02}")
}

fn lost_days(presence: Presence, now: SystemTime) -> Option<u64> {
    let Presence::Offline(Some(at)) = presence else {
        return None;
    };
    let age = now.duration_since(at).ok()?;
    (age > LOST_AFTER).then_some(age.as_secs() / 86_400)
}

fn field_name(field: &str) -> String {
    let path: Option<Vec<String>> = serde_json::from_str(field).ok();
    let field = path
        .as_ref()
        .and_then(|p| p.last())
        .map(|p| p.strip_prefix("o:").unwrap_or(p))
        .unwrap_or(field);
    let text = field.replace('_', " ");
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}

#[cfg(test)]
thread_local! {
    static RELAY_REFRESH_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn relay_refresh_calls() -> usize {
    RELAY_REFRESH_CALLS.with(|calls| calls.get())
}

impl State {
    pub(super) fn apply_relay_read(&mut self, read: super::refresh::RelayRead) -> bool {
        if self.relay_ui.fixture {
            return false;
        }
        let mut changed = false;
        if let Some(settings) = read.settings {
            changed |= self.hex.shell.relay != settings;
            self.hex.shell.relay = settings;
        }
        if !read.enabled {
            changed |= !self.relay_ui.peers.is_empty() || !self.relay_ui.conflicts.is_empty();
            self.relay_ui.peers.clear();
            self.relay_ui.conflicts.clear();
            return changed;
        }
        if let Some(status) = read.operational {
            changed |= self.relay_ui.operational != status;
            self.relay_ui.operational = status;
        }
        if let Some(peers) = read.peers {
            changed |= self.relay_ui.peers != peers;
            self.relay_ui.peers = peers;
        }
        if let Some(conflicts) = read.conflicts {
            changed |= self.relay_ui.conflicts != conflicts;
            self.relay_ui.conflicts = conflicts;
        }
        if let Some(records) = read.resolutions {
            changed |= self.relay_ui.resolutions != records;
            self.relay_ui.resolutions = records;
        }
        changed
    }

    pub fn relay_refresh(&mut self) {
        #[cfg(test)]
        RELAY_REFRESH_CALLS.with(|calls| calls.set(calls.get() + 1));
        if self.relay_ui.fixture {
            return;
        }
        if let Ok(settings) = core::Settings::load(&self.store.root) {
            self.hex.shell.relay = settings;
        }
        if !self.hex.shell.relay.enabled {
            self.relay_ui.peers.clear();
            self.relay_ui.conflicts.clear();
            return;
        }
        if let Ok(status) = core::operations::status(&self.store.root) {
            self.relay_ui.operational = status;
        }
        if let Ok(peers) = core::pairing::devices(&self.store.root) {
            self.relay_ui.peers = peers;
        }
        if let Ok(conflicts) = core::conflicts(&self.store.root) {
            self.relay_ui.conflicts = conflicts;
        }
        if let Ok(Some(preview)) = core::get(&self.store.root)
            && let Ok(records) = preview.resolutions()
        {
            self.relay_ui.resolutions = records;
        }
    }
    pub fn relay_cancel(&mut self) {
        self.relay_ui.generation += 1;
        self.relay_ui.job.take();
        self.relay_ui.code = None;
        self.relay_ui.expires = None;
        self.relay_ui.confirmation = None;
        self.relay_ui.waiting = false;
        self.relay_ui.join = TextEdit::default().secure().revealed(true);
        self.relay_ui.join_open = false;
    }
    pub(crate) fn relay_pair(&mut self, joining: bool) {
        if joining && !complete_code(&self.relay_ui.join.text) {
            return;
        }
        let code = joining.then(|| {
            SecretCode::new(
                std::mem::take(&mut self.relay_ui.join.text)
                    .split_whitespace()
                    .collect(),
            )
        });
        self.relay_cancel();
        self.relay_ui.error = None;
        match core::pairing::start(&self.store.root, code) {
            Ok((job, updates)) => {
                self.relay_ui.job = Some(job);
                self.relay_ui.waiting = true;
                let generation = self.relay_ui.generation;
                let events = self.events_tx.clone();
                let waker = self.waker.clone();
                std::thread::spawn(move || {
                    for update in updates {
                        if events
                            .send(Event::RelayPair { generation, update })
                            .is_err()
                        {
                            break;
                        }
                        if let Some(waker) = &waker {
                            waker();
                        }
                    }
                });
            }
            Err(_) => {
                self.relay_ui.error =
                    Some("Save a valid relay address in Advanced, then try pairing again.".into())
            }
        }
    }
    fn relay_confirm(&mut self, attempt: u64, accept: bool) {
        if self.relay_ui.confirmation.as_ref().map(|info| info.0) != Some(attempt) {
            return;
        }
        if !accept {
            self.relay_cancel();
            return;
        }
        if let Some(job) = &self.relay_ui.job {
            job.confirm(attempt, true);
            self.relay_ui.confirmation = None;
            self.relay_ui.waiting = true;
        }
    }
    pub fn relay_update(&mut self, generation: u64, update: Update) {
        if self.relay_ui.generation != generation {
            return;
        }
        match update {
            Update::Code { code, expires } => {
                self.relay_ui.code = Some(code);
                self.relay_ui.expires = Some(expires);
                self.relay_ui.waiting = false;
            }
            Update::Confirm {
                attempt,
                local_name,
                peer_name,
                phrase,
            } => {
                self.relay_ui.code = None;
                self.relay_ui.confirmation = Some((attempt, local_name, peer_name, phrase));
                self.relay_ui.waiting = false;
            }
            Update::Ready => {
                self.relay_cancel();
                if let Ok(settings) = core::Settings::load(&self.store.root) {
                    self.hex.shell.relay = settings;
                }
                self.relay_refresh();
                self.request_refresh();
                self.toast_warning = false;
                self.toast = Some((
                    "Device paired. Shared data will sync when both devices are online.".into(),
                    Instant::now(),
                ));
            }
            Update::TimedOut => {
                self.relay_cancel();
                self.relay_ui.error = Some(core::pairing::TIMED_OUT.into());
            }
            Update::Unconfirmed => {
                self.relay_cancel();
                self.relay_refresh();
                self.request_refresh();
                self.relay_ui.error = Some(core::pairing::UNCONFIRMED.into());
            }
            Update::Failed { stage, category } => {
                self.relay_cancel();
                self.relay_ui.error = Some(format!(
                    "Pairing failed at {stage} ({category}). Create a new code on both devices."
                ));
            }
        }
    }
}

pub fn tick(s: &mut State, tx: &mut Tx) -> bool {
    let mut changed = false;
    if s.hex.shell.relay.enabled && !s.relay_ui.fixture {
        tx.wake_after(Duration::from_secs(5));
        if s.relay_ui
            .status_checked
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(5))
        {
            s.relay_ui.status_checked = Some(Instant::now());
            let before: Vec<_> = s.relay_ui.peers.iter().map(|d| d.presence).collect();
            // In memory only: the client already tracks pongs, so this adds no traffic.
            if let Ok(Some(preview)) = core::get(&s.store.root) {
                let presence = preview.presence();
                for peer in s.relay_ui.peers.iter_mut().filter(|d| !d.local) {
                    peer.presence = presence
                        .get(&peer.token)
                        .copied()
                        .unwrap_or(Presence::Unknown);
                }
            }
            let moved = before
                != s.relay_ui
                    .peers
                    .iter()
                    .map(|d| d.presence)
                    .collect::<Vec<_>>();
            if let Ok(status) = core::operations::status(&s.store.root) {
                s.relay_ui.operational = status;
                changed = true;
            } else if moved {
                changed = true;
            }
        }
    }
    if let Some(expires) = s.relay_ui.expires {
        let now = Instant::now();
        if now >= expires {
            s.relay_cancel();
            s.relay_ui.error = Some("The code expired. Create a new code.".into());
            return true;
        }
        let left = expires.saturating_duration_since(now);
        if s.relay_ui.code.is_some() {
            tx.wake_after(left.min(Duration::from_secs(1)));
            let secs = seconds_left(expires, now);
            changed |= secs != s.relay_ui.shown_secs;
            s.relay_ui.shown_secs = secs;
        } else {
            tx.wake_after(left);
        }
    }
    changed
}

pub fn status_banner(s: &State, p: Palette) -> Option<El> {
    if !s.hex.shell.relay.enabled {
        return None;
    }
    let status = &s.relay_ui.operational;
    let icon = if status.read_only {
        &*super::icons::WARNING
    } else if status.message.starts_with("Relay unavailable.") {
        &*super::icons::CLOUD_OFF
    } else if status.message.starts_with("This address")
        || status.message.starts_with("Enter a valid")
    {
        &*super::icons::WARNING
    } else {
        return None;
    };
    Some(super::widgets::status_notice(&status.message, icon, p).key("relay-status-banner"))
}

pub fn section(s: &State, k: &Kit, p: Palette) -> El {
    if !s.hex.shell.relay.enabled {
        return col();
    }
    let mut out = col().w_full().min_w(0.0).gap(8.0);
    if s.relay_ui.operational.read_only {
        return out;
    }
    for conflict in &s.relay_ui.conflicts {
        out = out.child(chooser(s, conflict, p));
    }
    if !s.relay_ui.resolutions.is_empty() {
        let mut history = col().w_full().gap(8.0).padding(14.0);
        for record in s.relay_ui.resolutions.iter().rev().take(3) {
            let value = record
                .chosen
                .value
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| record.chosen.value.to_string());
            history = history.child(roles::SMALL.wrap(
                format!(
                    "{} chose {} for {}. {}. Both earlier versions are kept.",
                    record.device,
                    value,
                    field_name(&record.field).to_lowercase(),
                    human_time(&record.at)
                ),
                p.soft,
            ));
        }
        out = out.child(card("Recent choices", history, p));
    }
    let mut pair = col().w_full().gap(12.0).padding(14.0);
    if s.relay_ui.error.as_deref() == Some(core::pairing::TIMED_OUT) {
        pair = pair.child(
            roles::CONTROL
                .wrap(core::pairing::TIMED_OUT, p.warn)
                .role("alert")
                .key("relay-timeout-message"),
        );
    }
    if let Some((attempt, local, peer, phrase)) = &s.relay_ui.confirmation {
        let attempt = *attempt;
        pair=pair.child(roles::NAME.wrap("Confirm on both devices",p.ink))
            .child(roles::CONTROL.wrap(format!("This device: {local}    Other device: {peer}"),p.soft))
            .child(roles::SECTION.wrap(phrase,p.ink).key("relay-safety-phrase"))
            .child(roles::SMALL.wrap("Only confirm if these words and both device names match the other screen. No tasks flow to the new device until both sides confirm. If the other device shows an error or no words, choose Do not pair.",p.soft))
            .child(row().flex_wrap().gap(8.0).child(button("They match. Confirm","relay-confirm",p).on_press(move |s:&mut State|s.relay_confirm(attempt,true)))
                .child(button("Do not pair","relay-reject",p).on_press(move |s:&mut State|s.relay_confirm(attempt,false))));
    } else if let Some(code) = &s.relay_ui.code {
        let shown = format!(
            "{} {}",
            code.chars().take(4).collect::<String>(),
            code.chars().skip(4).collect::<String>()
        );
        let mut code_row = row()
            .flex_wrap()
            .items_center()
            .gap(super::kit::tokens::Space::X8)
            .child(
                roles::SECTION
                    .wrap(shown, p.ink)
                    .key("relay-invitation-code"),
            );
        if let Some(expires) = s.relay_ui.expires {
            code_row = code_row.child(
                super::widgets::chip(expires_label(expires, Instant::now()), p)
                    .key("relay-code-expires"),
            );
        }
        pair=pair.child(roles::NAME.wrap("Enter this code on the other device",p.ink))
            .child(code_row)
            .child(roles::SMALL.wrap("This code expires after 10 minutes and works once. Both devices must also confirm the matching safety words.",p.soft))
            .child(button("Cancel pairing","relay-cancel",p).self_start().on_press(|s:&mut State|s.relay_cancel()));
    } else if s.relay_ui.waiting {
        pair = pair
            .child(roles::CONTROL.wrap(
                "Waiting for the other device and its confirmation...",
                p.soft,
            ))
            .child(
                button("Cancel pairing", "relay-cancel", p)
                    .self_start()
                    .on_press(|s: &mut State| s.relay_cancel()),
            );
    } else {
        pair = pair.child(
            primary_button("Show a pairing code", "relay-host", p)
                .self_start()
                .on_press(|s: &mut State| s.relay_pair(false)),
        );
        if s.relay_ui.join_open {
            let ready = complete_code(&s.relay_ui.join.text);
            let mut join = button("Pair", "relay-join", p).button_disabled(!ready);
            if ready {
                join = join.on_press(|s: &mut State| s.relay_pair(true));
            }
            pair = pair.child(
                col()
                    .w_full()
                    .gap(8.0)
                    .child(roles::SMALL.wrap("Code from the other device", p.soft))
                    .child(
                        row()
                            .gap(8.0)
                            .items_center()
                            .child(
                                TextInput::new(&s.relay_ui.join)
                                    .secure()
                                    .revealed(true)
                                    .label("Code from the other device")
                                    .placeholder("1234 5678")
                                    .on_edit(|s: &mut State| &mut s.relay_ui.join)
                                    .on_change(|s: &mut State, _| group_code(&mut s.relay_ui.join))
                                    .on_submit(|s: &mut State, _| s.relay_pair(true))
                                    .build(k)
                                    .key("relay-join-code")
                                    .w(220.0),
                            )
                            .child(join),
                    ),
            );
        } else {
            pair = pair.child(
                super::widgets::action("Have a code? Enter it", p)
                    .key("relay-enter-code")
                    .self_start()
                    .on_press(|s: &mut State| {
                        s.relay_ui.join_open = true;
                        s.relay_ui.join = TextEdit::default().secure().revealed(true);
                    }),
            );
        }
    }
    out = out.child(card("Add a device", pair, p).key("relay-pair-card"));
    out = out.child(peers_card(s, p));
    if let Some(error) = &s.relay_ui.error
        && !matches!(
            error.as_str(),
            core::pairing::TIMED_OUT | core::pairing::UNCONFIRMED
        )
    {
        out = out.child(roles::SMALL.wrap(error, p.warn).role("alert"));
    }
    out
}

fn note(text: &str, key: &str, p: Palette) -> El {
    roles::SMALL.wrap(text, p.soft).padding(14.0).key(key)
}

/// Another device has the same name, so each of them also shows the end of its token.
fn shares_name(peers: &[PairedDevice], peer: &PairedDevice) -> bool {
    let name = peer.name.to_lowercase();
    !peer.tag.is_empty()
        && peers
            .iter()
            .filter(|o| o.name.to_lowercase() == name)
            .count()
            > 1
}

/// One device row. The name is one line that ends in an ellipsis, so a long or unbroken name stays
/// inside the card; the tag that tells twins apart sits after it and is never cut. Wide: the state sits on the right. Narrow: it sits under the name, in line with
/// the help text.
fn peer_row(s: &State, index: usize, peer: &PairedDevice, help: &str, p: Palette) -> El {
    let key = format!("relay-paired-device-{index}");
    let mut name = row().w_full().gap(6.0).child(
        roles::NAME
            .line(&peer.name, p.ink)
            .key(format!("relay-device-name-{index}")),
    );
    if shares_name(&s.relay_ui.peers, peer) {
        name = name.child(
            roles::NAME
                .wrap(format!("({})", peer.tag), p.soft)
                .key(format!("relay-device-tag-{index}")),
        );
    }
    let status = presence_control(index, peer, p);
    let help = roles::SMALL
        .wrap(help, p.soft)
        .key(format!("relay-device-help-{index}"));
    let shell = row_shell()
        .key(key.clone())
        .fill(group_highlight(s, &key, p))
        .child(icon_tile(row_icon(&key), p));
    if s.narrow.get() {
        shell.child(
            copy_column()
                .child(name)
                .child(row().child(status))
                .child(help),
        )
    } else {
        shell
            .child(copy_column().child(name).child(help))
            .child(status)
    }
}

fn presence_control(index: usize, peer: &PairedDevice, p: Palette) -> El {
    let key = format!("relay-presence-{index}");
    if peer.local {
        return super::widgets::chip("This device", p).key(format!("relay-this-device-{index}"));
    }
    let text = presence_text(peer.presence);
    if peer.presence == Presence::Online {
        super::widgets::badge(text, p.ok, Some(p.okbg)).key(key)
    } else {
        roles::SMALL.wrap(text, p.soft).key(key)
    }
}

fn saved_device(key: &str, name: &str, help: &str, p: Palette) -> El {
    super::cards::settings_row(true)
        .key(key)
        .child(super::cards::settings_copy(name, p).child(roles::META.wrap(help, p.soft)))
}

pub fn peers_card(s: &State, p: Palette) -> El {
    let mut body = col().w_full();
    if !s.hex.shell.relay.enabled {
        let relay = &s.hex.shell.relay;
        body = body.child(saved_device(
            "relay-local-pc",
            "This PC",
            "Your notes start here",
            p,
        ));
        for (index, (token, name)) in relay.peers.iter().enumerate() {
            if relay.unconfirmed.contains(token) {
                continue;
            }
            let name = if name.trim().is_empty() {
                "Paired device"
            } else {
                name.as_str()
            };
            body = body.child(super::widgets::hairline(p)).child(saved_device(
                &format!("relay-saved-device-{index}"),
                name,
                "Paired earlier",
                p,
            ));
        }
        #[cfg(target_os = "linux")]
        let line = relay.unavailable_reason.as_deref().map_or_else(
            || "Relay sync is off.".to_owned(),
            |reason| format!("Relay sync is off. {reason}."),
        );
        #[cfg(not(target_os = "linux"))]
        let line = "Relay sync is off. Turn it on in the Labs section below.".to_owned();
        body = body
            .child(super::widgets::hairline(p))
            .child(note(&line, "relay-off-notice", p));
        return card("Your devices", body, p).key("relay-peers-card");
    }
    let now = chrono::Local::now();
    for (index, peer) in s.relay_ui.peers.iter().enumerate() {
        let lost = lost_days(peer.presence, SystemTime::now()).filter(|_| !peer.unconfirmed);
        let help = peer_help(peer, now);
        let mut device = col()
            .w_full()
            .min_w(0.0)
            .key(format!("relay-device-{index}"))
            .child(peer_row(s, index, peer, &help, p));
        if peer.unconfirmed {
            device = device.child(
                roles::SMALL
                    .wrap(core::pairing::UNCONFIRMED, p.warn)
                    .padding(14.0)
                    .key(format!("relay-unconfirmed-notice-{index}")),
            );
        }
        if let Some(days) = lost {
            device = device.child(
                roles::SMALL
                    .wrap(
                        format!("Not seen for {days} days. If it is lost or stolen, turn off relay sync on all devices."),
                        p.warn,
                    )
                    .padding(14.0)
                    .key(format!("relay-lost-notice-{index}")),
            );
        }
        body = body.child(device);
    }
    if s.relay_ui.peers.iter().all(|d| d.local) {
        body = body
            .child(super::widgets::hairline(p))
            .child(note(NO_PEERS, "relay-no-peers", p));
    }
    if !s.relay_ui.peers.is_empty() {
        body = body.child(super::widgets::hairline(p)).child(note(
            "Removing a device is not available in this preview",
            "relay-removal-unavailable",
            p,
        ));
    }
    card("Your devices", body, p).key("relay-peers-card")
}

fn chooser(_s: &State, conflict: &Conflict, p: Palette) -> El {
    let mut body = col()
        .w_full()
        .gap(8.0)
        .padding(14.0)
        .child(roles::NAME.wrap(
            format!(
                "{} \u{00b7} {} has {} versions",
                flat(&conflict.title),
                field_name(&conflict.field),
                conflict.choices.len()
            ),
            p.ink,
        ))
        .child(roles::SMALL.wrap(
            "Choose a value to keep. Both earlier values stay in history.",
            p.soft,
        ));
    for (index, choice) in conflict.choices.iter().enumerate() {
        let (chosen, conflict) = (choice.clone(), conflict.clone());
        let value = choice
            .value
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| choice.value.to_string());
        if index > 0 {
            body = body.child(super::widgets::hairline(p));
        }
        body = body.child(
            row()
                .w_full()
                .items_center()
                .gap(12.0)
                .py(8.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .child(roles::CONTROL.wrap(value, p.ink))
                        .child(roles::SMALL.wrap(
                            format!("{} \u{00b7} {}", choice.device, human_time(&choice.at)),
                            p.soft,
                        )),
                )
                .child(
                    button(
                        "Keep this",
                        format!(
                            "relay-use-version-{}-{}-{index}",
                            conflict.task_id, conflict.field
                        ),
                        p,
                    )
                    .on_press(move |s: &mut State| {
                        let result = core::get(&s.store.root)
                            .and_then(|p| p.ok_or_else(|| std::io::Error::other("preview off")))
                            .and_then(|p| p.resolve_conflict(&conflict, &chosen));
                        if result.is_ok() {
                            s.toast_warning = false;
                            s.toast = Some((
                                "Choice saved. Both earlier versions remain in history.".into(),
                                Instant::now(),
                            ));
                            s.relay_refresh();
                            s.request_refresh();
                        } else {
                            s.relay_ui.error =
                                Some("Versions changed. Refresh and choose again.".into());
                        }
                    }),
                ),
        );
    }
    card("Resolve versions", body, p).key(format!(
        "relay-conflict-chooser-{}-{}",
        conflict.task_id, conflict.field
    ))
}

pub fn task_chooser(s: &State, task: &sidenote::core::TaskItem, p: Palette) -> Option<El> {
    let id = task.meeting_id.strip_prefix("manual/")?;
    let items: Vec<_> = s
        .relay_ui
        .conflicts
        .iter()
        .filter(|c| c.task_id == id || c.task_id.strip_prefix("$manual:") == Some(id))
        .collect();
    if items.is_empty() {
        None
    } else {
        Some(
            col()
                .w_full()
                .children(items.into_iter().map(|c| chooser(s, c, p))),
        )
    }
}

const DEMO_NAME: &str = "DEMO-PC";

fn demo_peer(name: &str, presence: Presence) -> PairedDevice {
    PairedDevice {
        token: format!("synthetic-{name}"),
        tag: String::new(),
        name: name.into(),
        local: false,
        unconfirmed: false,
        presence,
    }
}

pub fn scene(s: &mut State, kind: &str) {
    assert!(super::isolated());
    super::hex::settings::scene(s, "settings-sync");
    s.relay_ui.fixture = true;
    s.hex.shell.relay.enabled = true;
    s.hex.shell.relay.address = "ws://127.0.0.1:8787".into();
    s.hex.shell.relay_address = TextEdit::new("ws://127.0.0.1:8787");
    s.relay_ui.peers = vec![PairedDevice {
        token: "synthetic-local".into(),
        tag: String::new(),
        name: "DEMO-PC".into(),
        local: true,
        unconfirmed: false,
        presence: core::Presence::Online,
    }];
    match kind {
        "operational" | "unreachable" | "wrong-address" | "update-required" => {
            s.hex.shell.relay.address = "ws://127.0.0.1:8787".into();
            s.hex.shell.relay_address = TextEdit::new(&s.hex.shell.relay.address);
            s.hex.shell.advanced.insert("Sync");
            s.relay_ui.operational=core::operations::Operational {
                read_only:kind=="update-required",
                message:match kind {
                    "unreachable"=>"Relay unavailable. Check the address and your connection. Edits stay on this PC.",
                    "wrong-address"=>"This address did not answer as a Sidenote relay. Check the address in Advanced.",
                    "update-required"=>core::operations::UPDATE_REQUIRED,
                    _=>"Relay reachable. Both devices must be online to exchange changes."
                }.into(),
                last_contact:(kind!="wrong-address").then(||chrono::Utc::now().to_rfc3339()),
            };
            super::scene_scroll(s, "relay-last-contact");
        }
        "code" => {
            let sample = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("render clock")
                .subsec_nanos()
                % 100_000_000;
            s.relay_ui.code = Some(SecretCode::new(format!("{sample:08}")));
            s.relay_ui.expires = Some(Instant::now() + Duration::from_secs(600));
        }
        "confirm" => {
            s.relay_ui.confirmation = Some((
                1,
                "DEMO-PC".into(),
                "Travel laptop".into(),
                "amber birch cedar dawn elm fern glen harbor".into(),
            ))
        }
        "timeout" => {
            s.relay_ui.confirmation = Some((
                1,
                "DEMO-PC".into(),
                "Travel laptop".into(),
                "synthetic expired phrase".into(),
            ));
            s.relay_ui.waiting = true;
            s.relay_update(s.relay_ui.generation, Update::TimedOut);
        }
        "unconfirmed" => {
            s.relay_ui.peers.push(PairedDevice {
                token: "synthetic-peer".into(),
                tag: String::new(),
                name: "Travel laptop".into(),
                local: false,
                unconfirmed: true,
                presence: core::Presence::Unknown,
            });
            s.relay_update(s.relay_ui.generation, Update::Unconfirmed);
            super::scene_scroll(s, "relay-unconfirmed-notice-1");
        }
        "paired" => s.relay_ui.peers.push(PairedDevice {
            token: "synthetic-peer".into(),
            tag: String::new(),
            name: "Travel laptop".into(),
            local: false,
            unconfirmed: false,
            presence: core::Presence::Online,
        }),
        "devices-none" => super::scene_scroll(s, "relay-peers-card"),
        "devices-mixed" => {
            let midnight = chrono::Local::now()
                .date_naive()
                .and_hms_opt(0, 0, 0)
                .and_then(|t| t.and_local_timezone(chrono::Local).earliest())
                .expect("local midnight");
            let yesterday_1840 = SystemTime::from(midnight - chrono::Duration::minutes(320));
            s.relay_ui.peers.extend([
                demo_peer("Travel laptop", Presence::Online),
                demo_peer("Studio PC", Presence::Offline(Some(yesterday_1840))),
                demo_peer(
                    "Old tablet",
                    Presence::Offline(Some(SystemTime::now() - Duration::from_secs(20 * 86_400))),
                ),
            ]);
            super::scene_scroll(s, "relay-peers-card");
        }
        "devices-long" => {
            let spaced: String = "North wing shared laptop for the planning team "
                .repeat(2)
                .chars()
                .take(80)
                .collect();
            let unbroken: String = "StudioLaptop".repeat(7).chars().take(80).collect();
            s.relay_ui.peers.extend([
                demo_peer(spaced.trim_end(), Presence::Online),
                demo_peer(&unbroken, Presence::Offline(None)),
            ]);
            let mut waiting = demo_peer("Travel laptop", Presence::Unknown);
            waiting.unconfirmed = true;
            s.relay_ui.peers.push(waiting);
            super::scene_scroll(s, "relay-peers-card");
        }
        "devices-unknown" => {
            s.relay_ui.peers.extend([
                demo_peer("Travel laptop", Presence::Unknown),
                demo_peer("Studio PC", Presence::Unknown),
            ]);
            super::scene_scroll(s, "relay-peers-card");
        }
        "devices-twins" => {
            let unbroken: String = "StudioLaptop".repeat(7).chars().take(80).collect();
            let mut twins = Vec::new();
            for (name, tag, presence) in [
                ("Laptop", "a1b2", Presence::Online),
                ("Laptop", "c3d4", Presence::Offline(None)),
                (unbroken.as_str(), "e5f6", Presence::Online),
                (unbroken.as_str(), "0789", Presence::Unknown),
            ] {
                let mut twin = demo_peer(name, presence);
                twin.token = format!("synthetic-{name}-{tag}");
                twin.tag = tag.into();
                twins.push(twin);
            }
            s.relay_ui.peers.extend(twins);
            super::scene_scroll(s, "relay-peers-card");
        }
        "devices-rename" | "devices-rename-empty" => {
            // Real isolated state with relay on and one device, so Enter in the name field runs the
            // real save and refresh. The script in tools/ui-scripts edits and submits the field.
            let root = s.store.root.clone();
            sidenote::core::DeviceSettings::set_name(DEMO_NAME).expect("synthetic device name");
            core::Settings {
                enabled: true,
                ..Default::default()
            }
            .save(&root)
            .expect("isolated relay settings");
            s.relay_ui.fixture = false;
            s.relay_refresh();
            if kind.ends_with("empty") {
                s.hex.shell.device_name = TextEdit::new("");
            }
            super::scene_scroll(s, "device-name-input");
        }
        "devices-renamed" => {
            s.relay_ui.peers[0].name = "Studio PC".into();
            s.hex.shell.device_name = TextEdit::new("Studio PC");
            s.relay_ui
                .peers
                .push(demo_peer("Travel laptop", Presence::Online));
            super::scene_scroll(s, "relay-peers-card");
        }
        "conflict" | "shared-conflict" => {
            if kind == "shared-conflict" {
                core::seed_shared_render_conflict(&s.store.root).expect("isolated shared conflict");
            } else {
                core::seed_render_conflict(&s.store.root).expect("isolated synthetic conflict");
            }
            s.hex.shell.relay =
                core::Settings::load(&s.store.root).expect("synthetic relay settings");
            s.relay_ui.fixture = false;
            s.relay_refresh();
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Timelike};

    #[test]
    fn presence_lines_and_the_lost_device_threshold() {
        let now = chrono::Local
            .with_ymd_and_hms(2026, 11, 18, 12, 0, 0)
            .single()
            .unwrap();
        let at =
            SystemTime::from(now - chrono::Duration::hours(17) - chrono::Duration::minutes(20));
        assert_eq!(presence_text(Presence::Online), "Connected");
        assert_eq!(presence_text(Presence::Unknown), "Not known");
        assert_eq!(presence_text(Presence::Offline(None)), "Offline");
        assert_eq!(presence_text(Presence::Offline(Some(at))), "Offline");
        let make_peer = |local: bool, unconfirmed: bool, presence: Presence| PairedDevice {
            token: "synthetic-peer".into(),
            tag: String::new(),
            name: "Travel laptop".into(),
            local,
            unconfirmed,
            presence,
        };
        assert_eq!(
            peer_help(&make_peer(true, false, Presence::Online), now),
            "Other devices show this name."
        );
        assert_eq!(
            peer_help(&make_peer(false, true, Presence::Unknown), now),
            "Pairing not confirmed"
        );
        assert_eq!(
            peer_help(&make_peer(false, false, Presence::Online), now),
            "Paired for relay sync."
        );
        assert_eq!(
            peer_help(&make_peer(false, false, Presence::Unknown), now),
            "Paired for relay sync."
        );
        assert_eq!(
            peer_help(&make_peer(false, false, Presence::Offline(None)), now),
            "Not seen yet"
        );
        assert_eq!(
            peer_help(&make_peer(false, false, Presence::Offline(Some(at))), now),
            "Seen yesterday, 18:40"
        );
        let clock = SystemTime::from(now);
        let ago = |days: u64, extra: u64| {
            Presence::Offline(Some(clock - Duration::from_secs(days * 86_400 + extra)))
        };
        assert_eq!(
            lost_days(ago(14, 0), clock),
            None,
            "exactly 14 days is not lost"
        );
        assert_eq!(lost_days(ago(14, 1), clock), Some(14));
        assert_eq!(lost_days(ago(30, 0), clock), Some(30));
        assert_eq!(lost_days(Presence::Offline(None), clock), None);
        assert_eq!(lost_days(Presence::Online, clock), None);
        assert_eq!(lost_days(Presence::Unknown, clock), None);
    }

    #[test]
    fn countdown_formats_ten_minutes_under_a_minute_and_just_before_expiry() {
        let now = Instant::now();
        assert_eq!(
            expires_label(now + Duration::from_secs(600), now),
            "Expires in 10:00"
        );
        assert_eq!(
            expires_label(now + Duration::from_secs(59), now),
            "Expires in 0:59"
        );
        assert_eq!(
            expires_label(now + Duration::from_millis(500), now),
            "Expires in 0:01"
        );
        assert_eq!(
            expires_label(now + Duration::from_millis(1), now),
            "Expires in 0:01"
        );
        assert_eq!(expires_label(now, now), "Expires in 0:00");
    }

    #[test]
    fn tick_wakes_every_second_only_while_a_code_is_shown() {
        let mut s = State::new_in(None, false);
        s.relay_ui.fixture = true;
        s.hex.shell.relay.enabled = true;

        let mut tx = Tx::default();
        assert!(!tick(&mut s, &mut tx));
        assert_eq!(format!("{tx:?}"), format!("{:?}", Tx::default()));

        s.relay_ui.expires = Some(Instant::now() + Duration::from_secs(600));
        let mut tx = Tx::default();
        assert!(!tick(&mut s, &mut tx));
        let mut one_sec = Tx::default();
        one_sec.wake_after(Duration::from_secs(1));
        assert_ne!(format!("{tx:?}"), format!("{:?}", Tx::default()));
        assert_ne!(format!("{tx:?}"), format!("{one_sec:?}"));

        s.relay_ui.code = Some(SecretCode::new("12345678".into()));
        let mut tx = Tx::default();
        assert!(tick(&mut s, &mut tx));
        assert_eq!(format!("{tx:?}"), format!("{one_sec:?}"));
        s.relay_ui.expires = Some(Instant::now() + Duration::from_millis(400_500));
        assert!(tick(&mut s, &mut Tx::default()));
        assert!(!tick(&mut s, &mut Tx::default()));

        s.relay_ui.expires = Some(Instant::now() - Duration::from_secs(1));
        let mut tx = Tx::default();
        assert!(tick(&mut s, &mut tx));
        assert!(s.relay_ui.code.is_none());
        assert!(s.relay_ui.expires.is_none());
        assert_eq!(
            s.relay_ui.error.as_deref(),
            Some("The code expired. Create a new code.")
        );
    }

    fn section_light(s: &State, _: &mut rune::Cx<State>) -> El {
        let p = super::super::theme::palette(false);
        let k = super::super::theme::kit(&p);
        section(s, &k, p)
    }

    fn section_dark(s: &State, _: &mut rune::Cx<State>) -> El {
        let p = super::super::theme::palette(true);
        let k = super::super::theme::kit(&p);
        section(s, &k, p)
    }

    fn peers_off_light(s: &State, _: &mut rune::Cx<State>) -> El {
        let p = super::super::theme::palette(false);
        peers_card(s, p)
    }

    fn peers_off_dark(s: &State, _: &mut rune::Cx<State>) -> El {
        peers_card(s, super::super::theme::palette(true))
    }

    fn chooser_light(s: &State, _: &mut rune::Cx<State>) -> El {
        let p = super::super::theme::palette(false);
        chooser(s, &s.relay_ui.conflicts[0], p)
    }

    fn sample_peers_state(narrow: bool) -> State {
        let mut s = State::new_in(None, false);
        s.relay_ui.fixture = true;
        s.hex.shell.relay.enabled = true;
        s.narrow.set(narrow);
        s.relay_ui.code = Some(SecretCode::new("48291307".into()));
        s.relay_ui.expires = Some(Instant::now() + Duration::from_secs(600));
        let now = SystemTime::now();
        let long_name = "NorthWingSharedLaptop".repeat(4);
        let mut local = demo_peer("This PC", Presence::Online);
        local.local = true;
        let mut unconfirmed = demo_peer("Guest phone", Presence::Unknown);
        unconfirmed.unconfirmed = true;
        let mut twin_a = demo_peer("Laptop", Presence::Online);
        twin_a.token = "synthetic-twin-a".into();
        twin_a.tag = "a1b2".into();
        let mut twin_b = demo_peer("Laptop", Presence::Offline(None));
        twin_b.token = "synthetic-twin-b".into();
        twin_b.tag = "c3d4".into();
        s.relay_ui.peers = vec![
            local,
            demo_peer("Pixel 9", Presence::Online),
            demo_peer(
                "Work laptop",
                Presence::Offline(Some(now - Duration::from_secs(3600))),
            ),
            demo_peer(
                "Old tablet",
                Presence::Offline(Some(now - Duration::from_secs(20 * 86_400))),
            ),
            demo_peer("Spare phone", Presence::Unknown),
            unconfirmed,
            twin_a,
            twin_b,
            demo_peer(&long_name, Presence::Online),
        ];
        s
    }

    #[test]
    fn device_rows_and_countdown_render_wide_narrow_light_and_dark() {
        use rune::{Env, Runtime, text::TextSystem};
        let fonts = super::super::theme::fonts();
        let sans = (super::super::theme::SANS, "Inter Variable");

        for (size, narrow, dark, view) in [
            (
                (1280.0, 900.0),
                false,
                false,
                section_light as fn(&State, &mut rune::Cx<State>) -> El,
            ),
            (
                (1280.0, 900.0),
                false,
                true,
                section_dark as fn(&State, &mut rune::Cx<State>) -> El,
            ),
            (
                (390.0, 900.0),
                true,
                false,
                section_light as fn(&State, &mut rune::Cx<State>) -> El,
            ),
            (
                (390.0, 900.0),
                true,
                true,
                section_dark as fn(&State, &mut rune::Cx<State>) -> El,
            ),
        ] {
            let mut rt = Runtime::with_text(
                sample_peers_state(narrow),
                view,
                size,
                Env::new(dark, 1.0),
                TextSystem::new(fonts, sans),
            );
            rt.settle_all();
            rt.frame(0.0);
            let elements = rt.elements();
            let has_text = |needle: &str| {
                elements
                    .iter()
                    .any(|e| !e.exiting && e.text.as_deref() == Some(needle))
            };
            assert!(has_text("Add a device"), "pair card title missing");
            assert!(has_text("Your devices"), "peers card title missing");
            assert!(has_text("This device"), "local chip missing");
            assert!(
                has_text("Other devices show this name."),
                "local help missing"
            );
            assert!(has_text("Connected"), "connected badge missing");
            assert!(has_text("Paired for relay sync."), "connected help missing");
            assert!(has_text("Offline"), "offline label missing");
            assert!(has_text("Not seen yet"), "not seen help missing");
            assert!(has_text("Not known"), "unknown label missing");
            assert!(
                has_text("Pairing not confirmed"),
                "unconfirmed help missing"
            );
            assert!(
                has_text("(a1b2)") && has_text("(c3d4)"),
                "twin tags missing"
            );
            assert!(
                elements.iter().any(
                    |e| !e.exiting && e.text.as_deref().is_some_and(|t| t.starts_with("Seen "))
                ),
                "last seen line missing"
            );
            assert!(
                elements.iter().any(|e| !e.exiting
                    && e.text
                        .as_deref()
                        .is_some_and(|t| t.starts_with("Not seen for 20 days."))),
                "lost device warning missing"
            );
            let expires = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("relay-code-expires"))
                .expect("countdown tag missing");
            assert!(
                expires
                    .text
                    .as_deref()
                    .is_some_and(|t| t.starts_with("Expires in ")),
                "countdown label format"
            );
            assert_ne!(expires.role, "alert", "countdown must not be an alert");

            let card = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some("relay-peers-card"))
                .expect("peers card missing");
            let card_right = card.rect[0] + card.rect[2];
            for e in &elements {
                if !e.exiting
                    && e.text.is_some()
                    && e.rect[1] >= card.rect[1] - 0.5
                    && e.rect[1] <= card.rect[1] + card.rect[3] + 0.5
                {
                    assert!(
                        e.rect[0] + e.rect[2] <= card_right + 0.5,
                        "text {:?} crossed card right edge ({} > {card_right})",
                        e.text,
                        e.rect[0] + e.rect[2]
                    );
                }
            }
        }

        let mut off = State::new_in(None, false);
        off.relay_ui.fixture = true;
        off.hex.shell.relay.enabled = false;
        let mut rt = Runtime::with_text(
            off,
            peers_off_light,
            (1280.0, 900.0),
            Env::new(false, 1.0),
            TextSystem::new(fonts, sans),
        );
        rt.settle_all();
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some("Your devices")),
            "relay-off card title must be Your devices"
        );
    }

    #[test]
    fn disabled_sync_only_shows_confirmed_saved_names_without_presence() {
        crate::test_paths::isolate();
        use rune::{Env, Runtime, text::TextSystem};
        for width in [360.0, 1320.0] {
            for dark in [false, true] {
                for paired in [false, true] {
                    let mut s = State::new_in(None, false);
                    s.hex.shell.relay = Default::default();
                    let relay = &mut s.hex.shell.relay;
                    relay
                        .peers
                        .insert("pending".into(), "Pending tablet".into());
                    relay.unconfirmed.insert("pending".into());
                    if paired {
                        relay.peers.insert("saved".into(), "Studio laptop".into());
                    }
                    s.relay_ui
                        .peers
                        .push(demo_peer("Stale phone", Presence::Online));
                    let view: fn(&State, &mut rune::Cx<State>) -> El = if dark {
                        peers_off_dark
                    } else {
                        peers_off_light
                    };
                    let mut rt = Runtime::with_text(
                        s,
                        view,
                        (width, 900.0),
                        Env::new(dark, 1.0),
                        TextSystem::new(
                            super::super::theme::fonts(),
                            (super::super::theme::SANS, "Inter Variable"),
                        ),
                    );
                    rt.settle_all();
                    rt.frame(0.0);
                    let elements = rt.elements();
                    let has = |name: &str| elements.iter().any(|e| e.text.as_deref() == Some(name));
                    assert!(has("This PC"));
                    assert_eq!(has("Studio laptop"), paired);
                    assert_eq!(has("Paired earlier"), paired);
                    assert!(!has("Pending tablet") && !has("Stale phone") && !has("Online"));
                    for e in &elements {
                        if e.text.is_some() {
                            assert!(e.rect[0] >= -0.5 && e.rect[0] + e.rect[2] <= width + 0.5);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_relay_off_notice_points_to_the_labs_section_under_it() {
        use super::super::hex::settings::{Page, navigate, tests::settings_runtime};
        if sidenote::core::CHANNEL == sidenote::core::Channel::Stable {
            return;
        }
        for size in [(1280.0, 900.0), (390.0, 844.0)] {
            let _scoped = crate::test_paths::scoped();
            let mut state = State::new();
            state.open_hex();
            navigate(&mut state, Page::Sync, 0);
            state.hex.shell.relay = Default::default();
            #[cfg(target_os = "linux")]
            {
                state.hex.shell.relay.unavailable_reason =
                    Some(sidenote_sync::RELAY_UNAVAILABLE.into());
            }
            let rt = settings_runtime(state, size);
            let elements = rt.elements();
            let shown = |key: &str| {
                elements
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                    .unwrap_or_else(|| panic!("missing {key} at {size:?}"))
            };
            let notice = shown("relay-off-notice");
            let expected = if cfg!(target_os = "linux") {
                "Relay sync is off. Relay sync is not yet available on Linux."
            } else {
                "Relay sync is off. Turn it on in the Labs section below."
            };
            assert_eq!(notice.text.as_deref(), Some(expected), "{size:?}");
            let labs = shown("relay-labs-card");
            assert!(
                labs.rect[1] >= notice.rect[1] + notice.rect[3],
                "Labs is not below the notice at {size:?}"
            );
            let toggle = shown("relay-preview-toggle");
            assert!(
                toggle.path.starts_with(&labs.path),
                "the relay switch is not in Labs at {size:?}"
            );
        }
    }

    #[test]
    fn only_devices_with_the_same_name_get_a_tag() {
        let device = |name: &str, tag: &str| PairedDevice {
            token: format!("synthetic-{tag}"),
            tag: tag.into(),
            name: name.into(),
            local: false,
            unconfirmed: false,
            presence: Presence::Unknown,
        };
        let peers = [
            device("Laptop", "a1b2"),
            device("laptop", "c3d4"),
            device("Studio PC", "e5f6"),
            device("Tablet", ""),
            device("Tablet", ""),
        ];
        assert!(shares_name(&peers, &peers[0]) && shares_name(&peers, &peers[1]));
        assert!(!shares_name(&peers, &peers[2]), "a unique name has no tag");
        assert!(
            !shares_name(&peers, &peers[3]),
            "nothing to show without a tag"
        );
    }

    #[test]
    fn code_entry_groups_digits_and_keeps_the_pair_action_guarded() {
        let mut edit = TextEdit::new("1234").secure().revealed(true);
        group_code(&mut edit);
        assert!(
            !complete_code(&edit.text),
            "incomplete code enabled pairing"
        );
        edit.replace_text("12345678");
        group_code(&mut edit);
        assert!(
            edit.text.as_bytes().get(4) == Some(&b' '),
            "code was not grouped"
        );
        assert!(edit.anchor == 9 && edit.focus == 9, "caret left the code");
        assert!(complete_code(&edit.text), "grouped code was rejected");
        edit.replace_text("1234 567");
        group_code(&mut edit);
        assert!(!complete_code(&edit.text), "seven digits enabled pairing");
        assert!(
            !complete_code("1234 567x"),
            "non-digit code enabled pairing"
        );
        assert!(!complete_code("1234 56789"), "nine digits enabled pairing");
    }

    #[test]
    fn grouping_preserves_a_selection_inside_a_pasted_code() {
        let mut edit = TextEdit::new("12345678").secure().revealed(true);
        edit.anchor = 2;
        edit.focus = 6;
        group_code(&mut edit);
        assert!(
            edit.anchor == 2 && edit.focus == 7,
            "selection moved to another digit"
        );
    }

    #[test]
    fn conflict_times_use_local_days_and_minutes() {
        let now = chrono::Local
            .with_ymd_and_hms(2026, 11, 11, 12, 39, 42)
            .single()
            .unwrap();
        assert!(human_time_at(&now.to_rfc3339(), now) == "today, 12:39");
        let yesterday = now - chrono::Duration::days(1);
        assert!(human_time_at(&yesterday.to_rfc3339(), now) == "yesterday, 12:39");
        let utc = now.with_timezone(&chrono::Utc).to_rfc3339();
        let shown = human_time_at(&utc, now);
        assert!(shown == format!("today, {:02}:{:02}", now.hour(), now.minute()));
        assert!(human_time_at("", now) == "Time not recorded");
        assert!(field_name("owner") == "Owner");
    }

    #[test]
    fn conflict_chooser_heading_flattens_line_breaks() {
        use rune::{Env, Runtime, text::TextSystem};
        let expected = "Review Northwind quote \u{00b7} Owner has 2 versions";
        let mut plain_h = None;
        for raw in [
            "Review Northwind quote",
            "Review\nNorthwind\nquote",
            "Review\r\nNorthwind\r\nquote",
        ] {
            let mut s = State::new_in(None, false);
            s.relay_ui.conflicts = vec![Conflict {
                domain: String::new(),
                task_id: "northwind-1".into(),
                title: raw.into(),
                field: "owner".into(),
                choices: vec![
                    core::Choice {
                        value: serde_json::json!("Alex Contoso"),
                        device: "Laptop".into(),
                        at: String::new(),
                        source: "local".into(),
                    },
                    core::Choice {
                        value: serde_json::json!("Sam Northwind"),
                        device: "Studio PC".into(),
                        at: String::new(),
                        source: "remote".into(),
                    },
                ],
            }];
            let mut rt = Runtime::with_text(
                s,
                chooser_light,
                (720.0, 400.0),
                Env::new(false, 1.0),
                TextSystem::new(
                    super::super::theme::fonts(),
                    (super::super::theme::SANS, "Inter Variable"),
                ),
            );
            rt.settle_all();
            rt.frame(0.0);
            let elements = rt.elements();
            let card = elements
                .iter()
                .find(|e| {
                    !e.exiting
                        && e.key.as_deref() == Some("relay-conflict-chooser-northwind-1-owner")
                })
                .expect("conflict chooser card missing");
            let heading = elements
                .iter()
                .find(|e| {
                    !e.exiting
                        && e.path.starts_with(&card.path)
                        && e.text.as_deref() == Some(expected)
                })
                .unwrap_or_else(|| panic!("missing flattened heading for {raw:?}"));
            assert!(
                !heading.text_cut && heading.rect[3] <= roles::NAME.lh + 1.0,
                "{raw:?}: {:?}",
                heading.rect
            );
            let base_h = *plain_h.get_or_insert(heading.rect[3]);
            assert!(
                (heading.rect[3] - base_h).abs() <= 0.5,
                "{raw:?}: {} vs {base_h}",
                heading.rect[3]
            );
            assert!(
                !elements.iter().any(|e| {
                    !e.exiting
                        && e.path.starts_with(&card.path)
                        && e.text.as_deref().is_some_and(|t| t.contains(['\n', '\r']))
                }),
                "{raw:?}: raw line break remained"
            );
            assert_eq!(rt.state.relay_ui.conflicts[0].title, raw);
        }
    }
}
