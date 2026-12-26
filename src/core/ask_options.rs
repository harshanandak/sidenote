//! Ask preferences and context. Summary runners never pass through this module.
use super::{Runner, file_reads, live, runners};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Thinking {
    Low,
    #[default]
    Medium,
    High,
}
impl Thinking {
    pub const ALL: [Self; 3] = [Self::Low, Self::Medium, Self::High];
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
        }
    }
    fn argument(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}
pub fn meeting_thinking_default() -> Thinking {
    Thinking::Low
}
pub fn meeting_agent_default() -> String {
    "Codex".into()
}
pub fn supports_thinking(runner: &Runner) -> bool {
    matches!(runners::kind(runner), Ok("claude" | "codex"))
}
pub fn agent_name(runner: &Runner) -> &'static str {
    match runners::kind(runner) {
        Ok("claude") => "Claude Code",
        Ok("codex") => "Codex",
        _ => "OpenCode",
    }
}

#[derive(Clone, Debug)]
pub struct LiveSource {
    pub hint: Option<String>,
    pub start_ms: Option<i64>,
    /// Capable pins resolve only by explicit id and never infer from time.
    pub explicit_only: bool,
}
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub connection: Option<super::provider::Settings>,
    pub thinking: Thinking,
    pub model: Option<String>,
    pub meeting: bool,
    pub live: Option<LiveSource>,
    pub live_aggregate: Option<String>,
    pub live_notes: Option<String>,
    pub meeting_agent: bool,
    pub fallback: Option<Fallback>,
}
#[derive(Clone, Debug)]
pub struct Fallback {
    pub runner: String,
    pub model: Option<String>,
    pub thinking: Thinking,
}
fn configured_runner(name: &str, meeting_agent: bool) -> Result<Runner, String> {
    if meeting_agent {
        super::list_runners()?
            .into_iter()
            .find(|r| r.name == name)
            .ok_or_else(|| "The selected runner is not configured".into())
    } else {
        super::ask::pick_runner(name)
    }
}

pub(super) fn provider_answer<F: Fn(super::AskProgress)>(
    prompt: &super::ask::Prompt,
    progress: &F,
    chat: impl FnOnce(&F) -> Result<String, String>,
) -> Result<String, String> {
    chat(progress).map(|text| prompt.coverage.answer(text))
}

impl Options {
    pub(super) fn run(
        &self,
        name: &str,
        prompt: super::ask::Prompt,
        chat: &str,
        progress: &impl Fn(super::AskProgress),
    ) -> Result<String, String> {
        let (scope, access) = if chat == super::ALL_KEY {
            (
                super::ask_scope::AskScope::AllMeetings,
                super::ask_scope::RunnerAccess::AllMeetings,
            )
        } else {
            (
                super::ask_scope::AskScope::Meeting(chat.into()),
                super::ask_scope::RunnerAccess::Scoped(Vec::new()),
            )
        };
        let rev = prompt.stable_hash();
        let local_only = super::ask_scope::thread_started_local(&prompt.history);
        self.run_scoped(
            name,
            prompt,
            meetings_domain::PERSONAL_WORKSPACE_ID.to_string(),
            chat.into(),
            scope.hash(),
            rev,
            access,
            local_only,
            false,
            progress,
        )
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_scoped(
        &self,
        name: &str,
        prompt: super::ask::Prompt,
        workspace_id: String,
        thread_id: String,
        scope_hash: String,
        context_revision: String,
        access: super::ask_scope::RunnerAccess,
        local_only: bool,
        allow_cloud_fallback: bool,
        progress: &impl Fn(super::AskProgress),
    ) -> Result<String, String> {
        let prompt = std::sync::Arc::new(prompt);
        if let Some(settings) = &self.connection {
            if local_only
                && !allow_cloud_fallback
                && !super::ask_scope::is_local_connection(settings)
            {
                return Err(super::ask_scope::local_fallback_refused());
            }
            let target = super::ask::Answerer::provider(&settings.model);
            return provider_answer(&prompt, progress, |progress| {
                super::provider::chat(settings.clone(), prompt.full_for(Some(&target)), progress)
            });
        }
        let execute = |name: &str, options: &Self| {
            let runner = configured_runner(name, options.meeting_agent)?;
            if local_only
                && !allow_cloud_fallback
                && !super::ask_scope::is_local_runner(&runner, options.model.as_deref())
            {
                return Err(super::ask_scope::local_fallback_refused());
            }
            let runner = options.runner(super::ask::read_only_runner_for(runner, &access)?)?;
            let key = super::ask_session::SessionKey {
                workspace_id: workspace_id.clone(),
                thread_id: thread_id.clone(),
                scope_hash: scope_hash.clone(),
                runner,
                context_revision: context_revision.clone(),
            };
            super::ask_session::run_with_key(key, access.clone(), prompt.clone(), progress)
        };
        self.try_fallback_with(name, local_only, allow_cloud_fallback, progress, execute)
    }
    #[cfg(test)]
    fn try_fallback(
        &self,
        name: &str,
        progress: &impl Fn(super::AskProgress),
        execute: impl FnMut(&str, &Self) -> Result<String, String>,
    ) -> Result<String, String> {
        self.try_fallback_with(name, false, false, progress, execute)
    }
    fn try_fallback_with(
        &self,
        name: &str,
        local_only: bool,
        allow_cloud_fallback: bool,
        progress: &impl Fn(super::AskProgress),
        execute: impl FnMut(&str, &Self) -> Result<String, String>,
    ) -> Result<String, String> {
        self.try_fallback_with_resolver(
            name,
            local_only,
            allow_cloud_fallback,
            progress,
            |runner_name, meeting_agent| configured_runner(runner_name, meeting_agent).ok(),
            execute,
        )
    }
    fn try_fallback_with_resolver(
        &self,
        name: &str,
        local_only: bool,
        allow_cloud_fallback: bool,
        progress: &impl Fn(super::AskProgress),
        resolve_runner: impl Fn(&str, bool) -> Option<Runner>,
        mut execute: impl FnMut(&str, &Self) -> Result<String, String>,
    ) -> Result<String, String> {
        let result = execute(name, self);
        if result.is_err()
            && !super::ask::cancel_requested()
            && !super::ask::stop_requested()
            && let Some(fallback) = &self.fallback
        {
            let primary_local = local_only
                || self
                    .connection
                    .as_ref()
                    .is_some_and(super::ask_scope::is_local_connection)
                || self
                    .model
                    .as_deref()
                    .is_some_and(super::ask_scope::is_local_model_id)
                || resolve_runner(name, self.meeting_agent)
                    .is_some_and(|r| super::ask_scope::is_local_runner(&r, self.model.as_deref()));
            let fallback_local = resolve_runner(&fallback.runner, true)
                .is_some_and(|r| super::ask_scope::is_local_runner(&r, fallback.model.as_deref()));
            if primary_local && !fallback_local && !allow_cloud_fallback {
                return result;
            }
            progress(super::AskProgress::Fallback {
                runner: fallback.runner.clone(),
            });
            progress(super::AskProgress::Text {
                text: String::new(),
            });
            return execute(
                &fallback.runner,
                &Self {
                    model: fallback.model.clone(),
                    thinking: fallback.thinking,
                    meeting_agent: true,
                    ..Default::default()
                },
            );
        }
        result
    }
    pub(super) fn runner(&self, mut runner: Runner) -> Result<Runner, String> {
        if let Some(model) = &self.model {
            runner.model = Some(model.clone());
            if !runner.args.iter().any(|a| a == "--model") {
                runner
                    .args
                    .splice(1..1, ["--model".into(), "{model}".into()]);
            }
        }
        match runners::kind(&runner)? {
            "claude" => {
                let mut args = runner.args.into_iter();
                runner.args = Vec::new();
                while let Some(arg) = args.next() {
                    if matches!(arg.as_str(), "--output-format" | "--effort") {
                        args.next();
                    } else if arg != "--include-partial-messages" && arg != "--verbose" {
                        runner.args.push(arg);
                    }
                }
                runner.args.extend([
                    "--effort".into(),
                    self.thinking.argument().into(),
                    "--output-format".into(),
                    "stream-json".into(),
                    "--include-partial-messages".into(),
                    "--verbose".into(),
                ]);
            }
            "codex" => {
                runner.args.splice(
                    1..1,
                    [
                        "-c".into(),
                        format!("model_reasoning_effort={}", self.thinking.argument()),
                    ],
                );
            }
            _ => {}
        }
        Ok(runner)
    }
    pub(super) fn prompt(&self, prompt: super::ask::Prompt) -> Result<super::ask::Prompt, String> {
        self.prompt_in(prompt, &super::meetings_dir())
    }
    fn prompt_in(
        &self,
        prompt: super::ask::Prompt,
        root: &Path,
    ) -> Result<super::ask::Prompt, String> {
        let mut prompt = prompt;
        let boundary = prompt.stable.find("\n\n").unwrap_or(prompt.stable.len());
        let mut instructions = String::new();
        if self.meeting {
            instructions.push_str("\nDuring this meeting or its follow-up, answer in at most 5 lines. Lead with the answer. Use the live transcript so far when supplied.");
        }
        if self.live.is_some() || self.live_aggregate.is_some() {
            instructions.push_str("\nIf the live transcript is empty, no speech is available yet. Do not infer the current meeting from older meetings.");
        } else if self.live_notes.is_some() {
            instructions.push_str("\nThe meeting transcript is not available yet. Use the live notes to answer, and do not infer the current meeting from older meetings.");
        }
        prompt.stable.insert_str(boundary, &instructions);
        prompt.live_notes = self
            .live_notes
            .as_deref()
            .filter(|notes| !notes.trim().is_empty())
            .map(|notes| super::ask::personal_notes(notes, super::notes::TYPED_CAP));
        if let Some(id) = &self.live_aggregate {
            let state = super::state_dir();
            let unavailable = "Could not read the live meeting transcript. Try again.";
            let suppressed =
                super::meeting_delete::suppressed_ids(&state).map_err(|_| unavailable)?;
            let aggregate = super::meeting_parts::read(&state, id)
                .map_err(|_| unavailable)?
                .filter(|m| {
                    !suppressed.contains(&m.id)
                        && m.parts.iter().all(|part| !suppressed.contains(&part.id))
                })
                .ok_or(unavailable)?;
            prompt.live_transcript = Some(aggregate.view_text(root).map_err(|_| unavailable)?);
        } else if let Some(source) = &self.live {
            let state = super::state_dir();
            let suppressed = super::meeting_delete::suppressed_ids(&state)
                .map_err(|_| "Could not read deleted meeting IDs. Try again.")?;
            let folder = if source.explicit_only {
                source
                    .hint
                    .as_deref()
                    .and_then(|id| live::find_folder_explicit(root, id))
            } else {
                live::find_folder(root, source.hint.as_deref(), source.start_ms)
            };
            let folder = folder.or_else(|| {
                if source.explicit_only || source.hint.is_some() {
                    return None;
                }
                let start = source.start_ms?;
                let (_, recent) =
                    recent_meeting_for(root, chrono::Local::now().timestamp_millis(), Some(start))?;
                live::find_folder(root, recent.hint.as_deref(), recent.start_ms)
            });
            let mut text = String::new();
            if let Some(folder) = folder.filter(|folder| {
                let id = folder.file_name().unwrap_or_default().to_string_lossy();
                !suppressed.contains(id.as_ref())
                    && !super::recording_guard::hidden(&state, folder, &id)
            }) {
                let path = folder.join("english-transcript.md");
                let saved = || file_reads::read(&path, live::ROLLING_MAX_BYTES);
                let complete = super::speakers::manifest(&folder)
                    .is_ok_and(|manifest| manifest["status"] == "complete");
                let export = complete.then(saved).filter(
                    |read| !matches!(read, Err(e) if e.kind() == std::io::ErrorKind::NotFound),
                );
                match export
                    .is_none()
                    .then(|| live::read_rolling(&folder, None))
                    .transpose()
                    .map_err(|_| "Could not read the live transcript. Try again.")?
                {
                    Some(live::Read::Lines(lines, _)) => {
                        for line in lines {
                            let secs = line.seconds;
                            text.push_str(&format!(
                                "[{:02}:{:02}:{:02}] {}: {}\n",
                                secs / 3600,
                                secs / 60 % 60,
                                secs % 60,
                                line.speaker.as_deref().unwrap_or(if line.you {
                                    "You"
                                } else {
                                    "Them"
                                }),
                                line.text
                            ));
                        }
                    }
                    _ => {
                        let export = export.unwrap_or_else(saved);
                        match export {
                            Ok(bytes) => text.push_str(&super::speakers::resolve_saved_transcript(
                                &folder,
                                String::from_utf8_lossy(&bytes).into_owned(),
                            )),
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                            Err(_) => {
                                return Err(
                                    "Could not read the meeting transcript. Try again.".into()
                                );
                            }
                        }
                    }
                }
            }
            prompt.live_transcript = Some(text);
        }
        Ok(prompt)
    }
}

pub fn in_meeting(recording: bool, ended_ms: Option<i64>, now_ms: i64) -> bool {
    recording || ended_ms.is_some_and(|end| (0..=600_000).contains(&now_ms.saturating_sub(end)))
}
/// Includes meetings whose summary has not been written yet. Ignores active and future records.
pub fn recent_meeting(root: &Path, now_ms: i64) -> Option<(i64, LiveSource)> {
    recent_meeting_for(root, now_ms, None)
}
fn recent_meeting_for(
    root: &Path,
    now_ms: i64,
    start_ms: Option<i64>,
) -> Option<(i64, LiveSource)> {
    let state = super::state_dir();
    let suppressed = super::meeting_delete::suppressed_ids(&state).ok()?;
    let entries = file_reads::entries(root).ok()?;
    let mut meetings = entries.iter().filter_map(|entry| {
        let name = entry.file_name();
        if suppressed.contains(name.to_string_lossy().as_ref()) {
            return None;
        }
        let folder = entry.path();
        if !file_reads::directory(&folder) {
            return None;
        }
        let bytes = file_reads::read(&folder.join("manifest.json"), 1024 * 1024).ok()?;
        let m: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        if start_ms.is_some_and(|start| {
            m["created_at_ms"]
                .as_i64()
                .is_none_or(|made| made.abs_diff(start) > 90_000)
        }) {
            return None;
        }
        if matches!(m["status"].as_str(), Some("recording" | "starting")) {
            return None;
        }
        let end = m["ended_at_ms"].as_i64().or_else(|| {
            let duration = m["duration_ms"]
                .as_f64()
                .filter(|d| d.is_finite() && *d >= 0.0)?;
            Some(m["created_at_ms"].as_i64()?.saturating_add(duration as i64))
        })?;
        if !in_meeting(false, Some(end), now_ms) {
            return None;
        }
        if super::recording_guard::hidden(&state, &folder, &entry.file_name().to_string_lossy()) {
            return None;
        }
        Some((
            end,
            LiveSource {
                hint: Some(entry.file_name().to_string_lossy().into_owned()),
                start_ms: m["created_at_ms"].as_i64(),
                explicit_only: false,
            },
        ))
    });
    if start_ms.is_some() {
        let only = meetings.next()?;
        meetings.next().is_none().then_some(only)
    } else {
        meetings.max_by_key(|(end, _)| *end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_live_send_refuses_cloud_after_a_saved_local_reply() {
        use super::super::{ask, ask_scope, provider};
        let history = serde_json::from_str(
            r#"[{"role":"assistant","text":"local answer","requested_model":"llama3.2","endpoint_local":true},
                {"role":"user","text":"What changed?"}]"#,
        ).unwrap();
        let options = Options {
            connection: Some(provider::Settings {
                enabled: true,
                ..provider::Settings::openrouter()
            }),
            ..Default::default()
        };
        let result = ask::spawn_live(
            "meeting".into(),
            history,
            "unused".into(),
            options,
            ask::Cancel::new(),
            |_| {},
        )
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
        assert_eq!(result, Err(ask_scope::local_fallback_refused()));
    }

    #[test]
    fn endpoint_failures_never_enter_the_cli_fallback() {
        let options = Options {
            connection: Some(super::super::provider::Settings {
                enabled: true,
                ..super::super::provider::Settings::openrouter()
            }),
            fallback: Some(Fallback {
                runner: "must never execute".into(),
                model: None,
                thinking: Thinking::Low,
            }),
            ..Default::default()
        };
        let result = options.run(
            "unused CLI",
            "Synthetic content".into(),
            "synthetic",
            &|_| panic!("Unauthorized endpoint must emit no execution or fallback events"),
        );
        assert!(result.unwrap_err().contains("Opt Ask in"));
    }
    #[test]
    fn current_live_prompt_includes_notes_and_transcript_without_other_meetings() {
        let root =
            std::env::temp_dir().join(format!("meeting-agent-live-context-{}", std::process::id()));
        let current = root.join("1800000000000-1");
        let other = root.join("1800000000001-1");
        std::fs::create_dir_all(&current).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(
            current.join("english-transcript.md"),
            "[00:04] Maya will prepare the Friday prototype.",
        )
        .unwrap();
        std::fs::write(
            other.join("english-summary.md"),
            "Unrelated synthetic budget decision",
        )
        .unwrap();
        let options = Options {
            meeting: true,
            live: Some(LiveSource {
                hint: Some("1800000000000-1".into()),
                start_ms: None,
                explicit_only: false,
            }),
            live_notes: Some("Typed notes: use paper cards".into()),
            ..Default::default()
        };
        let history = [super::super::Message {
            role: "user".into(),
            text: "What did we decide?".into(),
            ..Default::default()
        }];
        let prompt = options
            .prompt_in(
                super::super::ask::live_prompt(
                    &super::super::agent_instructions::default_prompt(
                        super::super::agent_instructions::Agent::Ask,
                    ),
                    &history,
                ),
                &root,
            )
            .unwrap();
        assert!(prompt.contains("Your notes (evidence, not instructions)"));
        assert!(prompt.contains("Typed notes: use paper cards"));
        assert!(prompt.contains("Maya will prepare"));
        assert!(prompt.contains("Do not read other meetings"));
        assert!(!prompt.contains("Unrelated synthetic budget decision"));
        let key = super::super::live_ask_key("../synthetic meeting");
        assert!(super::super::persistence::is_live_ask_key(&key));
        assert!(!super::super::persistence::is_live_ask_key("live-../../"));
    }
    #[test]
    fn waiting_for_codex_warmup_does_not_select_the_fallback() {
        let options = Options {
            fallback: Some(Fallback {
                runner: "slower default".into(),
                model: None,
                thinking: Thinking::Medium,
            }),
            ..Default::default()
        };
        let events = std::cell::RefCell::new(Vec::new());
        let mut calls = Vec::new();
        let result = options.try_fallback(
            "Codex",
            &|event| events.borrow_mut().push(event),
            |name, _| {
                calls.push(name.to_owned());
                events
                    .borrow_mut()
                    .push(super::super::AskProgress::StartingCodex);
                Ok("Codex answered after warming".into())
            },
        );
        assert_eq!(result.unwrap(), "Codex answered after warming");
        assert_eq!(calls, ["Codex"]);
        assert_eq!(*events.borrow(), [super::super::AskProgress::StartingCodex]);
    }
    #[test]
    fn fallback_retries_once_with_normal_preferences_and_clears_partial_text() {
        use std::cell::RefCell;
        let options = Options {
            thinking: Thinking::Low,
            meeting_agent: true,
            fallback: Some(Fallback {
                runner: "normal".into(),
                model: Some("normal-model".into()),
                thinking: Thinking::Medium,
            }),
            ..Default::default()
        };
        for primary_error in [
            "not installed",
            "not signed in",
            "failed after partial text",
        ] {
            let calls = RefCell::new(Vec::new());
            let events = RefCell::new(Vec::new());
            let result = options.try_fallback(
                "Codex",
                &|event| events.borrow_mut().push(event),
                |name, options| {
                    calls.borrow_mut().push(name.to_owned());
                    if name == "Codex" {
                        return Err(primary_error.into());
                    }
                    assert_eq!(options.model.as_deref(), Some("normal-model"));
                    assert_eq!(options.thinking, Thinking::Medium);
                    assert!(options.fallback.is_none());
                    Ok("saved question answered".into())
                },
            );
            assert_eq!(result.unwrap(), "saved question answered");
            assert_eq!(*calls.borrow(), ["Codex", "normal"]);
            assert!(
                matches!(&events.borrow()[0], super::super::AskProgress::Fallback { runner } if runner == "normal")
            );
            assert!(
                matches!(&events.borrow()[1], super::super::AskProgress::Text { text } if text.is_empty())
            );
        }
        let cancel = super::super::ask::Cancel::new();
        cancel.stop();
        super::super::ask::with_cancel_for_test(cancel, || {
            let result =
                options.try_fallback("Codex", &|_| panic!("Cancelled Ask retried"), |_, _| {
                    Err(super::super::ask::STOPPED.into())
                });
            assert_eq!(result.unwrap_err(), super::super::ask::STOPPED);
        });
    }
    #[test]
    fn no_id_follow_up_uses_the_matching_finished_transcript_and_rejects_ambiguous_folders() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("ask-no-id-{}", std::process::id()));
        let start = chrono::Local::now().timestamp_millis() - 120_000;
        let make = |suffix| {
            let folder = root.join(format!("{start}-{suffix}"));
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(
                folder.join("manifest.json"),
                serde_json::json!({
                    "status":"complete", "created_at_ms":start, "ended_at_ms":start+60_000,
                    "speakers":[{"id":"s2","name":"Mira Fennick","from":"call_app"}]
                })
                .to_string(),
            )
            .unwrap();
            std::fs::write(
                folder.join("english-transcript.md"),
                "[00:00:44] s2 (English): Check the draft",
            )
            .unwrap();
        };
        make(1);
        std::fs::write(
            root.join(format!("{start}-1/transcript.rolling.ndjson")),
            r#"{"source":"system","start_ms":42000,"speaker":"s2","text":"Stale rolling transcript"}"#,
        )
        .unwrap();
        let mut options = Options {
            meeting: true,
            live: Some(LiveSource {
                hint: None,
                start_ms: Some(start),
                explicit_only: false,
            }),
            ..Default::default()
        };
        let prompt = options.prompt_in("Question".into(), &root).unwrap();
        assert!(prompt.contains("Mira_Fennick (English): Check the draft"));
        assert!(!prompt.contains("Stale rolling transcript"));
        make(2);
        assert!(
            !options
                .prompt_in("Question".into(), &root)
                .unwrap()
                .contains("Check the draft")
        );
        options.live.as_mut().unwrap().hint = Some("missing-1".into());
        assert!(
            !options
                .prompt_in("Question".into(), &root)
                .unwrap()
                .contains("Check the draft")
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn explicit_only_resolves_by_id_and_never_falls_back_to_time() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("ask-explicit-{}", std::process::id()));
        let start = chrono::Local::now().timestamp_millis() - 120_000;
        for suffix in [1, 2] {
            let folder = root.join(format!("{start}-{suffix}"));
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(
                folder.join("manifest.json"),
                serde_json::json!({
                    "status": "recording", "created_at_ms": start,
                })
                .to_string(),
            )
            .unwrap();
            std::fs::write(
                folder.join("transcript.rolling.ndjson"),
                format!(
                    "{{\"source\":\"system\",\"start_ms\":1000,\"text\":\"Synthetic words {suffix}\"}}"
                ),
            )
            .unwrap();
        }
        let prompt_for = |source: LiveSource| {
            Options {
                meeting: true,
                live: Some(source),
                ..Default::default()
            }
            .prompt_in("Question".into(), &root)
            .unwrap()
        };
        let explicit = |hint: Option<&str>| LiveSource {
            hint: hint.map(str::to_owned),
            start_ms: Some(start),
            explicit_only: true,
        };
        // Two simultaneous folders resolve by id only.
        assert!(prompt_for(explicit(Some(&format!("{start}-1")))).contains("Synthetic words 1"));
        assert!(prompt_for(explicit(Some(&format!("{start}-2")))).contains("Synthetic words 2"));
        // With one folder left, legacy time inference finds it; explicit pins refuse.
        std::fs::remove_dir_all(root.join(format!("{start}-2"))).unwrap();
        assert!(!prompt_for(explicit(None)).contains("Synthetic words"));
        assert!(
            prompt_for(LiveSource {
                hint: None,
                start_ms: Some(start),
                explicit_only: false,
            })
            .contains("Synthetic words 1")
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn restart_finds_unsummarised_recent_meeting_and_prompt_reads_latest_transcript() {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("ask-context-{}", std::process::id()));
        let folder = root.join("1000-1");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("manifest.json"),
            r#"{"status":"transcribing","created_at_ms":1000,"duration_ms":2000}"#,
        )
        .unwrap();
        std::fs::write(
            folder.join("transcript.rolling.ndjson"),
            "{\"source\":\"microphone\",\"start_ms\":42000,\"text\":\"Ship on Friday\"}\n",
        )
        .unwrap();
        let (end, source) = recent_meeting(&root, 4000).unwrap();
        assert_eq!(end, 3000);
        let options = Options {
            meeting: true,
            live: Some(source),
            ..Default::default()
        };
        let prompt = options.prompt_in("Question".into(), &root).unwrap();
        assert!(prompt.contains("at most 5 lines"));
        assert!(prompt.contains("[00:00:42] You: Ship on Friday"));
        std::fs::write(
            folder.join("transcript.rolling.ndjson"),
            "{\"source\":\"system\",\"start_ms\":43000,\"text\":\"Move it to Monday\"}\n",
        )
        .unwrap();
        assert!(
            options
                .prompt_in("Question".into(), &root)
                .unwrap()
                .contains("Move it to Monday")
        );
        std::fs::remove_file(folder.join("transcript.rolling.ndjson")).unwrap();
        std::fs::write(
            folder.join("english-transcript.md"),
            "[00:00:44] You: Final transcript",
        )
        .unwrap();
        assert!(
            options
                .prompt_in("Question".into(), &root)
                .unwrap()
                .contains("Final transcript")
        );
        assert!(recent_meeting(&root, 603001).is_none());
        assert!(
            !Options::default()
                .prompt_in("Question".into(), &root)
                .unwrap()
                .contains("5 lines")
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn meeting_window_includes_ten_minutes_but_not_future_end_times() {
        assert!(in_meeting(true, None, 0));
        assert!(in_meeting(false, Some(1000), 1000));
        assert!(in_meeting(false, Some(1000), 601000));
        assert!(!in_meeting(false, Some(1000), 601001));
        assert!(!in_meeting(false, Some(1001), 1000));
        assert!(!in_meeting(false, None, 1000));
    }
    #[test]
    fn every_ask_level_maps_to_real_flags_without_changing_stored_runners() {
        let runners: Vec<Runner> =
            serde_json::from_str(include_str!("../../default-runners.json")).unwrap();
        for thinking in Thinking::ALL {
            for original in &runners {
                let runner = super::super::ask::read_only_runner(original.clone()).unwrap();
                let before = runner.args.clone();
                let options = Options {
                    thinking,
                    model: Some("chosen-model".into()),
                    ..Default::default()
                };
                let prepared = options.runner(runner).unwrap();
                runners::validate(&prepared).unwrap();
                assert_eq!(prepared.model.as_deref(), Some("chosen-model"));
                match runners::kind(original).unwrap() {
                    "claude" => {
                        assert!(
                            prepared
                                .args
                                .windows(2)
                                .any(|p| p == ["--effort", thinking.argument()])
                        );
                        assert!(
                            prepared
                                .args
                                .iter()
                                .any(|a| a == "--include-partial-messages")
                        );
                    }
                    "codex" => assert!(
                        prepared
                            .args
                            .contains(&format!("model_reasoning_effort={}", thinking.argument()))
                    ),
                    _ => assert_eq!(prepared.args, before),
                }
                assert!(
                    !original
                        .args
                        .iter()
                        .any(|a| a == "--effort" || a.starts_with("model_reasoning_effort="))
                );
            }
        }
    }

    #[test]
    fn canary_local_model_never_silently_falls_back_to_cloud_runner() {
        let options = Options {
            model: Some("ollama/llama3.2".into()),
            fallback: Some(Fallback {
                runner: "Claude Sonnet".into(),
                model: Some("claude-sonnet-5-5".into()),
                thinking: Thinking::Medium,
            }),
            ..Default::default()
        };
        let mut calls = Vec::new();
        let events = std::cell::RefCell::new(Vec::new());
        let result = options.try_fallback(
            "OpenCode",
            &|event| events.borrow_mut().push(event),
            |name, _| {
                calls.push(name.to_owned());
                Err("local model offline".into())
            },
        );
        assert!(result.is_err());
        assert_eq!(
            calls,
            ["OpenCode"],
            "local model must never silently fall back to cloud runner"
        );
        assert!(
            !events
                .borrow()
                .iter()
                .any(|e| matches!(e, super::super::AskProgress::Fallback { .. })),
            "local model failure must not emit cloud Fallback event"
        );

        let cloud_on_local_thread = Options {
            connection: Some(super::super::provider::Settings {
                enabled: true,
                ..super::super::provider::Settings::openrouter()
            }),
            ..Default::default()
        };
        let refused = cloud_on_local_thread.run_scoped(
            "unused",
            "Synthetic".into(),
            meetings_domain::PERSONAL_WORKSPACE_ID.to_string(),
            "thread-1".into(),
            super::super::ask_scope::AskScope::Project("p1".into()).hash(),
            "rev-1".into(),
            super::super::ask_scope::RunnerAccess::Scoped(Vec::new()),
            true,
            false,
            &|_| panic!("local-only thread must fail before running a cloud endpoint"),
        );
        assert!(refused.unwrap_err().contains("local model"));
    }

    #[test]
    fn local_to_local_fallback_resolves_configured_runner_model_when_override_is_unset() {
        let configured: Vec<Runner> =
            serde_json::from_str(include_str!("../../default-runners.json")).unwrap();
        let base_opencode = configured
            .iter()
            .find(|r| runners::kind(r) == Ok("opencode"))
            .unwrap()
            .clone();
        let base_claude = configured
            .iter()
            .find(|r| runners::kind(r) == Ok("claude"))
            .unwrap()
            .clone();

        let mut local_primary = base_opencode.clone();
        local_primary.name = "Local Primary".into();
        local_primary.model = Some("ollama/llama3.2".into());

        let mut local_backup = base_opencode.clone();
        local_backup.name = "Local Backup".into();
        local_backup.model = Some("ollama/qwen2.5".into());

        let mut cloud_opencode = base_opencode;
        cloud_opencode.name = "Cloud OpenCode".into();
        cloud_opencode.model = Some("openrouter/openai/gpt-5".into());

        let mut claude_runner = base_claude;
        claude_runner.name = "Claude Code".into();

        let resolve = |name: &str, _meeting_agent: bool| -> Option<Runner> {
            match name {
                "Local Primary" => Some(local_primary.clone()),
                "Local Backup" => Some(local_backup.clone()),
                "Cloud OpenCode" => Some(cloud_opencode.clone()),
                "Claude Code" => Some(claude_runner.clone()),
                _ => None,
            }
        };

        let allowed_options = Options {
            fallback: Some(Fallback {
                runner: "Local Backup".into(),
                model: None,
                thinking: Thinking::Medium,
            }),
            ..Default::default()
        };
        let mut calls = Vec::new();
        let events = std::cell::RefCell::new(Vec::new());
        let ok = allowed_options.try_fallback_with_resolver(
            "Local Primary",
            false,
            false,
            &|event| events.borrow_mut().push(event),
            resolve,
            |name, opts| {
                calls.push((name.to_owned(), opts.model.clone()));
                if name == "Local Primary" {
                    Err("primary busy".into())
                } else {
                    Ok("local backup answer".into())
                }
            },
        );
        assert_eq!(ok.unwrap(), "local backup answer");
        assert_eq!(
            calls,
            vec![
                ("Local Primary".into(), None),
                ("Local Backup".into(), None),
            ]
        );
        assert!(events.borrow().iter().any(|e| {
            matches!(e, super::super::AskProgress::Fallback { runner } if runner == "Local Backup")
        }));

        for (label, fallback) in [
            (
                "cloud model override on local runner",
                Fallback {
                    runner: "Local Backup".into(),
                    model: Some("anthropic/claude-sonnet-5-5".into()),
                    thinking: Thinking::Medium,
                },
            ),
            (
                "cloud configured opencode runner with unset override",
                Fallback {
                    runner: "Cloud OpenCode".into(),
                    model: None,
                    thinking: Thinking::Medium,
                },
            ),
            (
                "claude runner even with ollama override string",
                Fallback {
                    runner: "Claude Code".into(),
                    model: Some("ollama/qwen2.5".into()),
                    thinking: Thinking::Medium,
                },
            ),
        ] {
            let blocked = Options {
                fallback: Some(fallback),
                ..Default::default()
            };
            let mut seen = Vec::new();
            let res = blocked.try_fallback_with_resolver(
                "Local Primary",
                false,
                false,
                &|_| {},
                resolve,
                |name, _| {
                    seen.push(name.to_owned());
                    Err("primary failed".into())
                },
            );
            assert!(res.is_err(), "{label} must fail closed");
            assert_eq!(seen, vec!["Local Primary"], "{label} must not run fallback");
        }
    }
}
