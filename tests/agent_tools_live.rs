use meetings_tools::{Access, Capability, ToolScope};
use serde_json::{Value, json};
use sidenote::core::{agent_tools, meetings_dir, state_dir};
use sidenote::mcp::cli::call_json;
use std::fs;
use std::path::Path;

mod common;
use common::Scoped;

const LIVE: &str = "1800000000000-1";
const NEXT: &str = "1800000100000-1";
const OFF: &str = "Live reading is off. The owner can turn it on in Sidenote Settings.";
const MISSING: &str =
    "No live meeting found. Leave out meeting_id to read the meeting being recorded now.";

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn switch(on: bool) {
    let config = json!({"version":1,"features":{},"notes":{},"live_transcript_for_agents":on});
    write(&state_dir().join("config.json"), &config.to_string());
}

fn status(id: &str, status: &str) {
    let manifest = json!({"id":id,"status":status,"created_at_ms":1800000000000_i64});
    let path = meetings_dir().join(id).join("manifest.json");
    write(&path, &manifest.to_string());
}

/// Appends one synthetic line, as the recorder does.
fn say(id: &str, second: u64, text: &str) {
    let path = meetings_dir().join(id).join("transcript.rolling.ndjson");
    let mut rows = fs::read_to_string(&path).unwrap_or_default();
    let row = json!({"source":"system","start_ms":second * 1000,"text":text});
    rows.push_str(&format!("{row}\n"));
    write(&path, &rows);
}

fn record(phase: &str, parts: &[(&str, u64)]) {
    let parts: Vec<_> = parts
        .iter()
        .map(|(id, duration)| {
            let started: i64 = id.split_once('-').unwrap().0.parse().unwrap();
            json!({"id":id,"started_ms":started,"duration_ms":duration})
        })
        .collect();
    let path = state_dir().join(format!("local/meeting-parts/{LIVE}.json"));
    let record = json!({"id":LIVE,"phase":phase,"parts":parts});
    write(&path, &record.to_string());
}

fn fixture() -> Scoped {
    let scoped = common::scoped();
    switch(true);
    status(LIVE, "recording");
    say(LIVE, 1, "CANARY one");
    scoped
}

fn live(args: Value, access: &Access) -> Result<Value, String> {
    let mcp = agent_tools::call_with_access("live_transcript", args.clone(), access);
    let cli = call_json("live_transcript", args, access);
    assert_eq!(mcp, cli);
    mcp.map(|result| result["data"].clone())
}

fn local(args: Value) -> Result<Value, String> {
    live(args, &Access::local_all())
}

fn texts(data: &Value) -> Vec<&str> {
    let lines = data["lines"].as_array().unwrap();
    lines
        .iter()
        .map(|line| line["text"].as_str().unwrap())
        .collect()
}

#[test]
fn reads_only_new_lines_and_changes_nothing_on_disk() {
    let _tmp = fixture();
    let files = || {
        let entries = fs::read_dir(state_dir()).unwrap();
        entries
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>()
    };
    let before = files();
    let first = local(json!({})).unwrap();
    assert_eq!(first["id"], LIVE);
    assert_eq!(first["state"], "recording");
    assert_eq!(
        first["lines"],
        json!([{"at_ms":1000,"speaker":"Them","text":"CANARY one",
            "citation":format!("[[{LIVE}@00:00:01]]")}])
    );
    say(LIVE, 0, "late");
    let args = json!({"cursor":first["nextCursor"],"meeting_id":LIVE});
    let second = local(args).unwrap();
    assert_eq!(texts(&second), ["late"]);
    assert_eq!(second["reset"], false);
    let none = local(json!({"cursor":second["nextCursor"]})).unwrap();
    assert!(texts(&none).is_empty());
    assert_eq!(files(), before);
}

#[test]
fn long_answers_are_cut_without_losing_a_line() {
    let _tmp = fixture();
    for n in 0..60 {
        say(LIVE, 2 + n, &format!("short {n}"));
    }
    for n in 0..3 {
        say(LIVE, 100 + n, &format!("{n}{}", "x".repeat(15_000)));
    }
    let path = meetings_dir().join(LIVE).join("transcript.rolling.ndjson");
    let expected = fs::read_to_string(path).unwrap().lines().count();
    let mut args = json!({});
    let mut found = 0;
    loop {
        let data = local(args).unwrap();
        assert!(texts(&data).len() <= 50);
        assert_eq!(data["reset"], false);
        found += texts(&data).len();
        if data["truncated"] == false {
            break;
        }
        args = json!({"cursor":data["nextCursor"]});
    }
    assert_eq!(found, expected);
}

#[test]
fn a_switch_that_is_off_missing_or_unreadable_refuses_even_a_valid_cursor() {
    let _tmp = fixture();
    let cursor = local(json!({})).unwrap()["nextCursor"].clone();
    say(LIVE, 2, "CANARY two");
    let config = state_dir().join("config.json");
    let on = fs::read_to_string(&config).unwrap();
    let refuse = |case: &str| {
        for args in [
            json!({}),
            json!({"cursor":cursor}),
            json!({"cursor":"broken"}),
            json!({"meeting_id":LIVE,"cursor":cursor}),
            json!({"meeting_id":"missing"}),
        ] {
            assert_eq!(local(args).unwrap_err(), OFF, "{case}");
        }
    };
    switch(false);
    refuse("off");
    fs::write(&config, r#"{"version":1,"features":{},"notes":{}}"#).unwrap();
    refuse("old settings");
    fs::write(&config, &on[..on.len() - 1]).unwrap();
    refuse("broken");
    fs::remove_file(&config).unwrap();
    refuse("missing");
    fs::create_dir(&config).unwrap();
    refuse("unreadable");
    fs::remove_dir(&config).unwrap();
    fs::write(&config, on).unwrap();
    let again = local(json!({"cursor":cursor})).unwrap();
    assert_eq!(texts(&again), ["CANARY two"]);
}

#[test]
fn needs_transcripts_read_and_no_grant() {
    let _tmp = fixture();
    let caps = |cap| Access::local_all().with_capabilities([cap].into());
    let allowed = caps(Capability::TranscriptsRead);
    assert_eq!(live(json!({}), &allowed).unwrap()["id"], LIVE);
    let granted = Access {
        grant_revision: Some("synthetic".into()),
        ..allowed
    };
    for access in [
        caps(Capability::MeetingsRead),
        caps(Capability::TasksPropose),
        granted,
    ] {
        assert_eq!(live(json!({}), &access).unwrap_err(), "MCP_ACCESS_DENIED");
    }
}

#[test]
fn out_of_scope_hidden_and_deleted_look_like_a_missing_meeting() {
    let _tmp = fixture();
    let own = Access::scoped(ToolScope::Meeting(LIVE.into()));
    assert_eq!(texts(&live(json!({}), &own).unwrap()), ["CANARY one"]);
    let unknown = json!({"meeting_id":"1800000000009-1"});
    for scope in [
        ToolScope::Meeting(NEXT.into()),
        ToolScope::None,
        ToolScope::Project("synthetic".into()),
    ] {
        let access = Access::scoped(scope);
        for args in [json!({}), json!({"meeting_id":LIVE}), unknown.clone()] {
            assert_eq!(live(args, &access).unwrap_err(), MISSING);
        }
    }

    let guard = state_dir().join(format!("local/recording-guard/{LIVE}.json"));
    write(&guard, r#"{"short":true,"kept":false}"#);
    for args in [json!({}), json!({"meeting_id":LIVE}), unknown.clone()] {
        assert_eq!(local(args).unwrap_err(), MISSING, "hidden");
    }
    fs::remove_file(&guard).unwrap();
    assert!(local(json!({})).is_ok());
    let deleted = state_dir().join("local/deleted-meeting-ids.json");
    for contents in [json!({LIVE:"synthetic"}).to_string(), "broken".into()] {
        write(&deleted, &contents);
        for args in [json!({}), json!({"meeting_id":LIVE}), unknown.clone()] {
            assert_eq!(local(args).unwrap_err(), MISSING, "deleted");
        }
    }
    fs::remove_file(&deleted).unwrap();

    for id in ["", "..", "../state", "C:\\x", "missing"] {
        assert_eq!(local(json!({"meeting_id":id})).unwrap_err(), MISSING);
    }
}

#[test]
fn an_ended_meeting_says_so_and_gives_no_lines() {
    let _tmp = fixture();
    let cursor = local(json!({})).unwrap()["nextCursor"].clone();
    say(LIVE, 2, "CANARY after");
    for ended in ["transcribing", "complete", "interrupted", "failed"] {
        status(LIVE, ended);
        for args in [
            json!({"meeting_id":LIVE}),
            json!({"meeting_id":LIVE,"cursor":cursor}),
            json!({"cursor":cursor}),
        ] {
            let data = local(args).unwrap();
            assert_eq!(
                (&data["id"], &data["state"]),
                (&json!(LIVE), &json!("ended"))
            );
            assert_eq!(data["lines"], json!([]));
            assert_eq!(data["nextCursor"], Value::Null);
        }
        assert_eq!(local(json!({})).unwrap_err(), MISSING);
    }
    status(NEXT, "recording");
    say(NEXT, 1, "next meeting");
    let next = local(json!({"cursor":cursor})).unwrap();
    assert_eq!(
        (texts(&next), &next["reset"]),
        (vec!["next meeting"], &json!(true))
    );
}

#[test]
fn a_paused_meeting_keeps_its_cursor_into_the_next_part() {
    let _tmp = fixture();
    record("Recording", &[(LIVE, 0)]);
    let first = local(json!({})).unwrap();
    assert_eq!(first["state"], "recording");
    say(LIVE, 5, "before the pause");
    status(LIVE, "complete");
    record("Paused", &[(LIVE, 60_000)]);
    let paused = local(json!({"cursor":first["nextCursor"]})).unwrap();
    assert_eq!(paused["state"], "paused");
    assert_eq!(texts(&paused), ["before the pause"]);
    status(NEXT, "recording");
    say(NEXT, 2, "after the pause");
    record("Recording", &[(LIVE, 60_000), (NEXT, 0)]);
    for id in [LIVE, NEXT] {
        let args = json!({"meeting_id":id,"cursor":paused["nextCursor"]});
        let resumed = local(args).unwrap();
        assert_eq!(
            (&resumed["id"], &resumed["state"]),
            (&json!(LIVE), &json!("recording"))
        );
        assert_eq!(
            (texts(&resumed), &resumed["reset"]),
            (vec!["after the pause"], &json!(false))
        );
        assert_eq!(resumed["lines"][0]["at_ms"], 62_000);
    }
    record("Ended", &[(LIVE, 60_000), (NEXT, 9_000)]);
    let ended = local(json!({"cursor":paused["nextCursor"]})).unwrap();
    assert_eq!(
        (&ended["state"], &ended["lines"]),
        (&json!("ended"), &json!([]))
    );
}

#[test]
fn a_broken_cursor_is_a_clear_error() {
    let _tmp = fixture();
    let error = local(json!({"cursor":"broken"})).unwrap_err();
    assert_eq!(error, "Invalid cursor. Restart without cursor.");
}
