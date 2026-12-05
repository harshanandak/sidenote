use serde::Deserialize;
use serde_json::{Value, json};
use sidenote::hex_engine::{
    CALL_TIMEOUT, Discovery as Endpoint, hidden_help_in, raw_control, supports_protocol,
};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

// Old probe output() had no cap; keep it generous so a long `history --json` still counts.
const HELP_LIMIT: usize = 16 * 1024 * 1024;
// The old probe read control replies up to 4 MiB; a large vocabulary list can exceed the engine's 1 MiB.
const CONTROL_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Deserialize)]
struct Discovery {
    #[serde(flatten)]
    endpoint: Endpoint,
    #[serde(rename = "apiVersion")]
    api_version: Option<String>,
    pid: Option<u32>,
}

fn control(d: &Discovery, command: &str, key: Option<&str>) -> Result<Value, &'static str> {
    let mut request = json!({"command": command});
    if let Some(key) = key {
        request["key"] = json!(key);
    }
    raw_control(&d.endpoint, request, CALL_TIMEOUT, CONTROL_LIMIT)
}

fn result(v: &Result<Value, &'static str>, expected: &str) -> &'static str {
    match v {
        Ok(v) if supports_protocol(&v["version"]) && v["status"] == expected => "supported",
        Err("control unavailable") => "missing",
        Ok(v)
            if v["status"] == "error"
                && (v["code"] == "unsupported" || v["code"] == "unknown-command") =>
        {
            "missing"
        }
        _ => "error",
    }
}
fn row(name: &str, status: &str, detail: &str) {
    println!("{name:<32} {status:<10} {detail}");
}
fn cli(hex: &Path, exe: &Path, args: &[&str]) -> Option<String> {
    hidden_help_in(hex, exe, args, Instant::now() + CALL_TIMEOUT, HELP_LIMIT).ok()
}
fn help_has(out: &Option<String>, text: &str) -> bool {
    out.as_deref()
        .is_some_and(|o| o.split_whitespace().any(|w| w == text))
}
fn advertised(yes: bool) -> &'static str {
    if yes { "supported" } else { "error" }
}

pub fn run() -> i32 {
    println!("Hex compatibility probe (read-only)");
    let hex = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("hex");
    let d: Discovery = match fs::read(hex.join("local-api.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
    {
        Some(d) => d,
        None => {
            eprintln!("Discovery unavailable or invalid (credential redacted)");
            return 1;
        }
    };
    if d.endpoint.token.contains(['\r', '\n']) {
        eprintln!("Invalid discovery credential (redacted)");
        return 1;
    }
    println!(
        "Discovery API version: {}",
        d.api_version
            .as_deref()
            .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
            .unwrap_or("unknown")
    );
    let status = control(&d, "status", None);
    println!(
        "Control protocol: {}",
        status
            .as_ref()
            .ok()
            .and_then(|v| v["version"].as_u64())
            .map_or("unknown".to_string(), |n| n.to_string())
    );
    let report = status
        .as_ref()
        .ok()
        .filter(|v| supports_protocol(&v["version"]) && v["status"] == "status");
    let app_version = report.and_then(|v| v["app_version"].as_str()).filter(|v| {
        !v.is_empty()
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
    });
    println!("Hex version: {}", app_version.unwrap_or("unknown"));
    let exe = app_version
        .map(|v| hex.join("versions").join(v).join("hex.com"))
        .or_else(|| {
            let pid = d.pid?;
            let output = sidenote::platform::windows_powershell()
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    &format!("(Get-Process -Id {pid}).Path"),
                ])
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let path = PathBuf::from(String::from_utf8(output.stdout).ok()?.trim());
            if !path.file_name()?.eq_ignore_ascii_case("hex.exe") {
                return None;
            }
            Some(path.with_file_name("hex.com"))
        });
    let help = |args: &[&str]| exe.as_deref().and_then(|p| cli(&hex, p, args));
    let root_help = help(&["--help"]);
    let meetings_help = help(&["meetings", "--help"]);
    let dictation_help = help(&["dictation", "--help"]);
    let settings_help = help(&["settings", "--help"]);
    let vocabulary_help = help(&["vocabulary", "--help"]);
    let history = help_has(&root_help, "history")
        .then(|| help(&["history", "--json"]))
        .flatten();
    let history_count = history
        .as_deref()
        .and_then(|o| serde_json::from_str::<Value>(o).ok())
        .and_then(|v| {
            v.as_array()
                .map(Vec::len)
                .or_else(|| v["entries"].as_array().map(Vec::len))
        });
    let model_status = help_has(&root_help, "model")
        .then(|| help(&["model", "status"]))
        .flatten();
    let settings = control(&d, "settings-get", None);
    let get = control(&d, "settings-get", Some("meetings"));
    let models = control(&d, "model-list", None);
    let vocabulary = control(&d, "vocabulary-list", None);
    println!("\n{:<32} {:<10} Evidence", "Feature", "Result");
    row(
        "Protocol / status",
        result(&status, "status"),
        "authenticated read",
    );
    row(
        "Capabilities",
        advertised(report.is_some_and(|v| v["capabilities"].is_object())),
        "status report",
    );
    row(
        "Dictation state",
        advertised(report.is_some_and(|v| v["capture"]["state"].is_string())),
        "status report",
    );
    for (label, word, help) in [
        ("Record start", "record", &meetings_help),
        ("Record stop", "stop", &meetings_help),
        ("Dictation start", "start", &dictation_help),
        ("Dictation stop", "stop", &dictation_help),
        ("Dictation toggle", "toggle", &dictation_help),
        ("Paste last", "paste-last", &root_help),
        ("Settings set", "set", &settings_help),
        ("Vocabulary add", "add", &vocabulary_help),
        ("Vocabulary remove", "remove", &vocabulary_help),
    ] {
        row(
            label,
            advertised(help_has(help, word)),
            if help_has(help, word) {
                "present, not exercised (CLI help)"
            } else {
                "not established by help"
            },
        );
    }
    for name in [
        "Meetings list",
        "Meetings show latest",
        "Meetings search",
        "Meetings chapters",
        "Rolling transcript",
    ] {
        row(
            name,
            "error",
            "not exercised: meetings directory prohibited",
        );
    }
    row(
        "Settings list",
        result(&settings, "settings"),
        "values suppressed",
    );
    row(
        "Settings get",
        result(&get, "settings"),
        "values suppressed",
    );
    row(
        "Vocabulary list",
        result(&vocabulary, "vocabulary"),
        "entries suppressed",
    );
    row(
        "Models list",
        result(&models, "models"),
        "values suppressed",
    );
    row(
        "Models status",
        advertised(model_status.is_some()),
        "CLI output suppressed",
    );
    row(
        "History list",
        advertised(history_count.is_some()),
        &history_count.map_or("count unavailable".to_string(), |n| {
            format!("{n} returned; text suppressed")
        }),
    );
    row(
        "Hotkeys",
        advertised(result(&settings, "settings") == "supported"),
        "settings registry; actual bindings suppressed",
    );
    row(
        "Headless / hidden host",
        "error",
        "not exercised; no verified capability",
    );
    row(
        "Events stream",
        "error",
        "not connected: preserve existing subscriber",
    );
    row(
        "CLI output capture",
        advertised(root_help.as_deref().is_some_and(|o| !o.is_empty())),
        "hex.com --help; hidden process, piped stdout",
    );
    if let Some(caps) = report.and_then(|v| v["capabilities"].as_object()) {
        println!("\nReported capabilities:");
        for (key, value) in caps {
            if let Some(enabled) = value.as_bool()
                && key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                println!("  {key}: {enabled}");
            }
        }
    }
    if result(&status, "status") == "supported" {
        0
    } else {
        1
    }
}
