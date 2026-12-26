//! Local client setup. Writes happen only after an explicit Add action.
mod agents;
#[cfg(test)]
mod isolated_tests;
mod json_config;
pub use agents::{Agent, Status, add_all, discover};
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Client {
    #[default]
    ClaudeCode,
    ClaudeDesktop,
    Codex,
    Cursor,
    OpenCode,
}
impl Client {
    pub const ALL: [Self; 5] = [
        Self::ClaudeCode,
        Self::ClaudeDesktop,
        Self::Codex,
        Self::Cursor,
        Self::OpenCode,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::ClaudeDesktop => "Claude Desktop",
            Self::Codex => "Codex",
            Self::Cursor => "Cursor",
            Self::OpenCode => "OpenCode",
        }
    }
    pub fn config_path(self) -> PathBuf {
        let home = crate::platform::home();
        match self {
            Self::ClaudeCode => home.join(".claude.json"),
            Self::ClaudeDesktop => {
                crate::platform::data_home().join("Claude/claude_desktop_config.json")
            }
            Self::Codex => codex_home()
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".codex"))
                .join("config.toml"),
            Self::Cursor => home.join(".cursor/mcp.json"),
            Self::OpenCode => {
                let base = home.join(".config/opencode");
                if base.join("opencode.jsonc").is_file() {
                    base.join("opencode.jsonc")
                } else {
                    base.join("opencode.json")
                }
            }
        }
    }
    pub fn config(self, exe: &Path) -> String {
        let path = exe.to_string_lossy();
        match self {
            Self::ClaudeCode => format!("claude mcp add --transport stdio --scope user sidenote -- '{}' --mcp", path.replace('\'', "''")),
            Self::Codex => format!("[mcp_servers.sidenote]\ncommand = {}\nargs = [\"--mcp\"]", serde_json::to_string(path.as_ref()).unwrap()),
            Self::ClaudeDesktop | Self::Cursor => serde_json::to_string_pretty(&json!({"mcpServers":{"sidenote":{"command":path,"args":["--mcp"]}}})).unwrap(),
            Self::OpenCode => serde_json::to_string_pretty(&json!({"mcp":{"sidenote":{"type":"local","command":[path,"--mcp"],"enabled":true}}})).unwrap(),
        }
    }
}
fn claude() -> Result<PathBuf, String> {
    let runner = super::Runner {
        name: "Claude Code".into(),
        program: "claude".into(),
        args: vec![],
        stdin: false,
        tools: false,
        model: None,
    };
    super::runners::executable(&runner).or_else(|_| {
        let path = crate::platform::home().join(if cfg!(windows) { ".local/bin/claude.exe" } else { ".local/bin/claude" });
        super::runners::executable(&super::Runner { program: path.to_string_lossy().into_owned(), ..runner })
    }).map_err(|_| "Claude Code was not found. Install its native Windows CLI, reopen Sidenote, or use the copyable command.".into())
}
fn run(program: &Path, args: &[&std::ffi::OsStr]) -> Result<std::process::Output, String> {
    run_within(program, args, Duration::from_secs(30))
}
fn collect(
    pipe: Option<impl std::io::Read + Send + 'static>,
    index: usize,
    sender: std::sync::mpsc::Sender<(usize, Vec<u8>)>,
) {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        let _ = sender.send((index, bytes));
    });
}
/// One deadline covers the child and the reading of its output. At the deadline the whole
/// process job is killed, so a descendant that keeps the pipes open cannot hold the page.
fn run_within(
    program: &Path,
    args: &[&std::ffi::OsStr],
    limit: Duration,
) -> Result<std::process::Output, String> {
    use crate::platform::CommandExt;
    let timeout = || {
        "The MCP client did not finish within 30 seconds. Check its MCP settings before retrying."
            .to_string()
    };
    let mut child = crate::platform::worker_command(program)
        .map_err(|_| "Could not prepare the MCP client command.".to_string())?
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // CREATE_NO_WINDOW | CREATE_SUSPENDED: the child joins its job before it runs, so no
        // descendant can start outside the job and escape the deadline kill.
        .creation_flags(0x08000004)
        .spawn()
        .map_err(|_| {
            "Could not start the MCP client. Check its installation and try again.".to_string()
        })?;
    #[cfg(test)]
    isolated_tests::before_attach();
    let job = match crate::platform::ProcessJob::attach(&child) {
        Ok(job) => job,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Could not prepare the MCP client command.".into());
        }
    };
    if crate::platform::resume_suspended(&child).is_err() {
        drop(job);
        let _ = child.kill();
        let _ = child.wait();
        return Err("Could not prepare the MCP client command.".into());
    }
    let (sender, receiver) = std::sync::mpsc::channel();
    collect(child.stdout.take(), 0, sender.clone());
    collect(child.stderr.take(), 1, sender);
    #[cfg(test)]
    isolated_tests::after_resume();
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                drop(job);
                let _ = child.kill();
                let _ = child.wait();
                return Err(timeout());
            }
        }
    };
    let mut output = [Vec::new(), Vec::new()];
    for _ in 0..2 {
        match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok((index, bytes)) => output[index] = bytes,
            Err(_) => {
                drop(job);
                return Err(timeout());
            }
        }
    }
    drop(job);
    let [stdout, stderr] = output;
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}
const STABLE_UNAVAILABLE: &str = "External MCP is unavailable in Sidenote Stable.";

pub fn add_to_claude(exe: &Path) -> Result<String, String> {
    if matches!(super::CHANNEL, super::Channel::Stable) {
        return Err(STABLE_UNAVAILABLE.into());
    }
    let cli = claude()?;
    register(exe, |args| run(&cli, args))
}
fn missing(output: &std::process::Output) -> bool {
    if output.status.code() != Some(1) {
        return false;
    }
    [&output.stdout, &output.stderr].iter().any(|bytes| {
        let text = String::from_utf8_lossy(bytes).to_lowercase();
        let old = "no mcp server found with name: sidenote";
        text.match_indices(old).any(|(i, _)| {
            text[i + old.len()..]
                .chars()
                .next()
                .is_none_or(|c| c.is_whitespace() || c == '.')
        }) || text.contains("no mcp server named \"sidenote\"")
            || text.contains("no mcp server named 'sidenote'")
    })
}

fn register(
    exe: &Path,
    mut command: impl FnMut(&[&std::ffi::OsStr]) -> Result<std::process::Output, String>,
) -> Result<String, String> {
    let check = command(&["mcp".as_ref(), "get".as_ref(), "sidenote".as_ref()])?;
    if check.status.success() {
        return Err("Claude Code already has a sidenote connection. Nothing was replaced. Check it with claude mcp get sidenote.".into());
    }
    let absent = missing(&check);
    if !absent {
        return Err("Could not check existing Claude Code connections. Nothing was added. Run claude mcp get sidenote to check.".into());
    }
    let result = command(&[
        "mcp".as_ref(),
        "add".as_ref(),
        "--transport".as_ref(),
        "stdio".as_ref(),
        "--scope".as_ref(),
        "user".as_ref(),
        "sidenote".as_ref(),
        "--".as_ref(),
        exe.as_os_str(),
        "--mcp".as_ref(),
    ])?;
    if !result.status.success() {
        return Err("Claude Code could not add the connection. Check claude mcp get sidenote, or use the copyable command.".into());
    }
    let saved = command(&["mcp".as_ref(), "get".as_ref(), "sidenote".as_ref()])?;
    if !saved.status.success() {
        return Err("Claude Code accepted the command, but the connection could not be verified. Check claude mcp get sidenote.".into());
    }
    Ok("Added to Claude Code for your user account. Restart its MCP session to connect. To undo, run claude mcp remove --scope user sidenote.".into())
}

fn codex_home() -> Option<std::ffi::OsString> {
    #[cfg(test)]
    {
        Some(crate::test_home().join("codex").into_os_string())
    }
    #[cfg(not(test))]
    {
        std::env::var_os("CODEX_HOME")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_preserves_windows_paths_and_arguments() {
        let path = Path::new(r#"C:\Users\A person's name\current\sidenote.exe"#);
        for client in [Client::ClaudeDesktop, Client::Cursor, Client::OpenCode] {
            let value: serde_json::Value = serde_json::from_str(&client.config(path)).unwrap();
            let command = if client == Client::OpenCode {
                &value["mcp"]["sidenote"]["command"][0]
            } else {
                &value["mcpServers"]["sidenote"]["command"]
            };
            assert_eq!(command, &json!(path.to_string_lossy()));
        }
        let config = Client::Codex.config(path);
        let value: String = serde_json::from_str(
            config
                .lines()
                .nth(1)
                .unwrap()
                .strip_prefix("command = ")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(value, path.to_string_lossy());
        assert!(Client::ClaudeCode.config(path).contains("A person''s name"));
        assert!(Client::ClaudeCode.config(path).contains("--scope user"));
    }
}

#[cfg(test)]
mod registration_tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;
    #[cfg(windows)]
    use std::os::windows::process::ExitStatusExt;
    fn output(ok: bool, stderr: &str) -> std::process::Output {
        std::process::Output {
            status: std::process::ExitStatus::from_raw(if ok {
                0
            } else if cfg!(windows) {
                1
            } else {
                1 << 8
            }),
            stdout: vec![],
            stderr: stderr.as_bytes().to_vec(),
        }
    }
    #[test]
    fn add_uses_separate_arguments_and_checks_exit_and_readback() {
        let exe = Path::new(r"C:\A B\sidenote.exe");
        for (add_ok, read_ok) in [(false, false), (true, false), (true, true)] {
            let mut step = 0;
            let result = register(exe, |args| {
                step += 1;
                if step == 1 {
                    return Ok(output(false, "No MCP server found with name: sidenote"));
                }
                if step == 2 {
                    assert_eq!(
                        args,
                        [
                            "mcp".as_ref(),
                            "add".as_ref(),
                            "--transport".as_ref(),
                            "stdio".as_ref(),
                            "--scope".as_ref(),
                            "user".as_ref(),
                            "sidenote".as_ref(),
                            "--".as_ref(),
                            exe.as_os_str(),
                            "--mcp".as_ref()
                        ]
                    );
                    return Ok(output(add_ok, ""));
                }
                assert_eq!(step, 3);
                Ok(output(read_ok, ""))
            });
            assert_eq!(result.is_ok(), add_ok && read_ok);
            assert_eq!(step, if add_ok { 3 } else { 2 });
        }
    }
}
