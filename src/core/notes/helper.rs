use super::{Helper, partial::Partial};
use crate::core::{
    runner_process,
    runners::{self, AskProgress, Runner},
};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

pub(super) const NOTES_TIMEOUT: Duration = Duration::from_secs(15 * 60);
pub(super) const TASKS_TIMEOUT: Duration = Duration::from_secs(5 * 60);
pub(super) const TITLE_TIMEOUT: Duration = Duration::from_secs(60);

impl Helper {
    /// Detection is independent of whether this release permits a helper to run.
    pub fn offered(self) -> bool {
        matches!(self, Self::Claude | Self::Codex)
    }
    pub fn models(self) -> Vec<crate::core::ask_session::Model> {
        crate::core::ask_session::models(&runner(self, ""))
    }
    pub fn default_model(self) -> &'static str {
        match self {
            Self::Claude => "claude-sonnet-5-5",
            Self::Codex => "gpt-6.1-terra",
            Self::OpenCode => "",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
        }
    }
}

pub(in crate::core) fn runner(helper: Helper, model: &str) -> Runner {
    let (program, args, tools): (&str, Vec<&str>, bool) = match helper {
        Helper::Claude => (
            "claude",
            vec![
                "-p",
                "--model",
                "{model}",
                "--strict-mcp-config",
                "--tools",
                "",
                "--no-session-persistence",
                "--output-format",
                "json",
            ],
            false,
        ),
        Helper::Codex => (
            "codex",
            vec![
                "exec",
                "--model",
                "{model}",
                "--sandbox",
                "read-only",
                "-c",
                "approval_policy=\"never\"",
                "--ephemeral",
                "--skip-git-repo-check",
                "--json",
                "-",
            ],
            true,
        ),
        Helper::OpenCode => (
            "opencode",
            vec!["run", "--format", "json", "--agent", "plan"],
            true,
        ),
    };
    Runner {
        name: helper.name().into(),
        program: program.into(),
        args: args.into_iter().map(str::to_owned).collect(),
        stdin: true,
        tools,
        model: Some(
            if model.trim().is_empty() {
                helper.default_model()
            } else {
                model
            }
            .into(),
        ),
    }
}

/// The same Claude request, with the answer sent as it is written.
fn streaming(mut runner: Runner) -> Runner {
    for arg in &mut runner.args {
        if arg == "json" {
            *arg = "stream-json".into();
        }
    }
    runner
        .args
        .extend(["--verbose", "--include-partial-messages"].map(str::to_owned));
    runner
}

pub(super) use crate::core::meeting_job::Failure;

/// The test seam never launches a CLI or inspects the host's helper installation.
pub(super) trait Run {
    fn translate(
        &mut self,
        _snapshot: &super::translation::Snapshot,
        _prompt: String,
        _end: Instant,
    ) -> Result<String, &'static str> {
        Err("helper_not_text_only")
    }
    fn installed(&self, helper: Helper) -> bool;
    fn glossary(&self) -> Vec<String> {
        Vec::new()
    }
    fn run(
        &mut self,
        helper: Helper,
        model: &str,
        prompt: String,
        timeout: Duration,
    ) -> Result<String, Failure>;
    /// As `run`, but may show the unfinished answer. Only the returned answer counts.
    fn run_shown(
        &mut self,
        helper: Helper,
        model: &str,
        prompt: String,
        timeout: Duration,
        _partial: &Partial,
    ) -> Result<String, Failure> {
        self.run(helper, model, prompt, timeout)
    }
    /// Asks for the quick title and hands the reply to `publish`. The notes do
    /// not need it, so a real CLI answers on its own thread while they are written.
    fn title(
        &mut self,
        helper: Helper,
        model: &str,
        prompt: String,
        publish: impl FnOnce(Result<String, Failure>) + Send + 'static,
    ) -> Background {
        publish(self.run(helper, model, prompt, TITLE_TIMEOUT));
        Background(None)
    }
}
/// Work that must end before the meeting's claims are released: dropping this waits for it.
pub(super) struct Background(Option<std::thread::JoinHandle<()>>);
impl Drop for Background {
    fn drop(&mut self) {
        if let Some(thread) = self.0.take() {
            let _ = thread.join();
        }
    }
}
pub(super) struct Cli<'a> {
    pub root: Option<PathBuf>,
    pub activity: Option<&'a crate::updates::ActivityGuard>,
}

impl Cli<'static> {
    pub fn new(root: Option<PathBuf>) -> Self {
        Self {
            root,
            activity: None,
        }
    }
}
pub(super) fn authorized(root: &std::path::Path, helper: Helper) -> Result<bool, Failure> {
    if !helper.offered() {
        return Ok(false);
    }
    Ok(crate::core::Config::load_in(root)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::WouldBlock {
                Failure::Busy
            } else {
                Failure::Backend { exit: None }
            }
        })?
        .notes
        .is_some_and(|s| {
            s.engine() == super::Engine::App
                && s.helper == Some(helper)
                && s.enabled_at_ms.is_some()
        }))
}
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "sidenote-notes-{}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
impl Run for Cli<'_> {
    fn title(
        &mut self,
        helper: Helper,
        model: &str,
        prompt: String,
        publish: impl FnOnce(Result<String, Failure>) + Send + 'static,
    ) -> Background {
        #[cfg(all(test, windows))]
        if runner_process::fixture_active() {
            publish(self.run(helper, model, prompt, TITLE_TIMEOUT));
            return Background(None);
        }
        let mut cli = Cli::new(self.root.clone());
        let model = model.to_owned();
        Background(Some(super::attempt::spawn_with_cancel(move || {
            publish(cli.run(helper, &model, prompt, TITLE_TIMEOUT));
        })))
    }
    fn translate(
        &mut self,
        snapshot: &super::translation::Snapshot,
        prompt: String,
        end: Instant,
    ) -> Result<String, &'static str> {
        let root = self.root.as_ref().ok_or("translation_consent_changed")?;
        if !crate::core::Config::load_existing(root).is_ok_and(|c| snapshot.authorized_by(&c)) {
            return Err("translation_consent_changed");
        }
        if !matches!(snapshot.helper, Helper::OpenCode | Helper::Claude) {
            return Err("helper_not_text_only");
        }
        let scratch = Scratch::new().map_err(|_| "translation_storage_failed")?;
        let authorize =
            || crate::core::Config::load_existing(root).is_ok_and(|c| snapshot.authorized_by(&c));
        let claude =
            (snapshot.helper == Helper::Claude).then(|| runner(Helper::Claude, &snapshot.model));
        let invoke = |capability, input| {
            runner_process::run_classified(
                match &claude {
                    Some(runner) => {
                        runner_process::Invocation::ClaudeTranslation(runner, root, &authorize, end)
                    }
                    None => runner_process::Invocation::Translation {
                        model: &snapshot.model,
                        capability,
                        location: &snapshot.location,
                        payment: &snapshot.payment,
                        authorize: &authorize,
                    },
                },
                input,
                &scratch.0,
                end.checked_duration_since(runner_process::deadline::now())
                    .filter(|left| !left.is_zero())
                    .ok_or("translation_timed_out")?,
                false,
                |_| {},
                self.activity,
            )
            .map_err(|e| match e.category {
                "HELPER_TOOL_USE" => "helper_tool_use",
                "HELPER_TIMEOUT" => "translation_timed_out",
                "HELPER_AUTH" => "helper_auth",
                "HELPER_LIMIT" => "helper_limit",
                "HELPER_UNAVAILABLE_LINUX" => "helper_unavailable_linux",
                "HELPER_UNQUALIFIED" => "helper_unqualified",
                "HELPER_PAYMENT" => "translation_payment_route_unavailable",
                "HELPER_CONSENT" => "translation_consent_changed",
                _ => "helper_unsupported",
            })
            .and_then(|reply| {
                if authorize() {
                    Ok(reply)
                } else {
                    Err("translation_consent_changed")
                }
            })
        };
        if claude.is_some() {
            return invoke(None, prompt);
        }
        let capability = invoke(
            None,
            serde_json::json!({"model":snapshot.model}).to_string(),
        )?;
        invoke(Some(capability.as_str()), prompt)
    }
    fn installed(&self, helper: Helper) -> bool {
        #[cfg(all(test, windows))]
        if runner_process::fixture_active() {
            return true;
        }
        runners::installed(&runner(helper, ""))
    }
    fn glossary(&self) -> Vec<String> {
        #[cfg(all(test, windows))]
        if runner_process::fixture_active() {
            return Vec::new();
        }
        crate::hex_engine::HexEngine::new()
            .vocabulary_list()
            .unwrap_or_default()
            .into_iter()
            .take(1000)
            .map(|entry| entry.term.chars().take(200).collect())
            .collect()
    }
    fn run(
        &mut self,
        helper: Helper,
        model: &str,
        prompt: String,
        timeout: Duration,
    ) -> Result<String, Failure> {
        self.invoke(helper, model, prompt, timeout, None)
    }
    /// Only Claude streams. The other helpers send whole messages, with nothing to show early.
    fn run_shown(
        &mut self,
        helper: Helper,
        model: &str,
        prompt: String,
        timeout: Duration,
        partial: &Partial,
    ) -> Result<String, Failure> {
        let partial = (helper == Helper::Claude).then_some(partial);
        self.invoke(helper, model, prompt, timeout, partial)
    }
}
impl Cli<'_> {
    fn invoke(
        &self,
        helper: Helper,
        model: &str,
        prompt: String,
        timeout: Duration,
        partial: Option<&Partial>,
    ) -> Result<String, Failure> {
        if !helper.offered() {
            return Err(Failure::Consent);
        }
        #[cfg(target_os = "linux")]
        if cfg!(target_os = "linux") {
            return Err(Failure::LinuxUnavailable);
        }
        if let Some(root) = &self.root
            && !authorized(root, helper)?
        {
            return Err(Failure::Consent);
        }
        if !self.installed(helper) {
            return Err(Failure::Missing);
        }
        let scratch = Scratch::new().map_err(|_| Failure::Backend { exit: None })?;
        let mut runner = runner(helper, model);
        if partial.is_some() {
            runner = streaming(runner);
        }
        let invocation = if partial.is_some() {
            runner_process::Invocation::Streamed(&runner)
        } else {
            runner_process::Invocation::General(&runner, None)
        };
        runner_process::run_classified(
            invocation,
            prompt,
            &scratch.0,
            timeout,
            false,
            |progress| {
                if let (Some(partial), AskProgress::Text { text }) = (partial, &progress) {
                    partial.show(text);
                }
            },
            self.activity,
        )
        .map_err(|error| {
            if error.category == "HELPER_TIMEOUT" {
                Failure::TimedOut
            } else if error.category == "HELPER_UNAVAILABLE_LINUX" {
                Failure::LinuxUnavailable
            } else if error.category == "HELPER_LIMIT" {
                Failure::Limit { exit: error.exit }
            } else if error.category == "HELPER_AUTH" {
                Failure::Auth { exit: error.exit }
            } else {
                Failure::Backend { exit: error.exit }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_helper_stops_with_typed_unavailable_before_lookup_or_launch() {
        assert_eq!(
            Cli::new(None).run(Helper::Codex, "", "synthetic".into(), Duration::ZERO),
            Err(Failure::LinuxUnavailable)
        );
    }
    #[test]
    fn locked_commands_validate_and_never_load_runner_settings() {
        for helper in [Helper::Claude, Helper::Codex, Helper::OpenCode] {
            let r = runner(helper, "test-model");
            runners::validate(&r).unwrap();
            assert!(r.stdin);
            assert!(!r.args.iter().any(|a| a.contains("prompt_file")));
            if helper == Helper::OpenCode {
                assert!(!r.args.iter().any(|a| a == "--model"));
            }
        }
        let claude = runner(Helper::Claude, "");
        assert!(!claude.tools);
        assert!(claude.args.windows(2).any(|a| a == ["--tools", ""]));
        assert!(
            runner(Helper::Codex, "")
                .args
                .windows(2)
                .any(|a| a == ["--sandbox", "read-only"])
        );
    }
    #[test]
    fn background_work_ends_before_its_owner_moves_on() {
        let ended = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = ended.clone();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let work = Background(Some(std::thread::spawn(move || {
            released.recv().unwrap();
            flag.store(true, Ordering::SeqCst);
        })));
        assert!(!ended.load(Ordering::SeqCst));
        release.send(()).unwrap();
        drop(work);
        assert!(ended.load(Ordering::SeqCst));
    }
    #[test]
    fn each_call_gets_an_empty_distinct_directory() {
        let a = Scratch::new().unwrap();
        let b = Scratch::new().unwrap();
        assert_ne!(a.0, b.0);
        assert_eq!(fs::read_dir(&a.0).unwrap().count(), 0);
        let path = a.0.clone();
        drop(a);
        assert!(!path.exists());
    }
}
