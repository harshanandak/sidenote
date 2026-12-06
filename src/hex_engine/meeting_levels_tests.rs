use super::*;
use LevelsRead::{Idle, Unavailable};
use std::{
    net::TcpListener,
    sync::{Arc, Mutex},
};
struct FakeApi {
    discovery: Discovery,
    requests: Arc<Mutex<Vec<String>>>,
    worker: thread::JoinHandle<()>,
}
impl FakeApi {
    fn start(replies: Vec<(u16, String)>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        let worker = thread::spawn(move || {
            for (status, body) in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let response = format!(
                    "HTTP/1.1 {status} fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(response.as_bytes()).unwrap();
                let mut request = Vec::new();
                stream.read_to_end(&mut request).unwrap();
                seen.lock()
                    .unwrap()
                    .push(String::from_utf8(request).unwrap());
            }
        });
        Self {
            discovery: Discovery {
                port,
                token: "synthetic".into(),
            },
            requests,
            worker,
        }
    }
    fn requests(self) -> Vec<String> {
        self.worker.join().unwrap();
        self.requests.lock().unwrap().clone()
    }
}
fn levels(id: &str) -> Value {
    json!({
        "id": id,
        "microphoneRms": 0.25,
        "systemRms": 0.5,
        "levelAgeMs": 12,
        "soundAgeMs": 30,
        "stale": false,
        "muted": false,
        "warning": null,
    })
}
fn read(api: &FakeApi, reader: &mut MeetingLevelsReader, id: Option<&str>) -> Result<LevelsRead> {
    reader.read_at(&api.discovery, id, Duration::from_secs(2))
}
fn state(api: &FakeApi, reader: &mut MeetingLevelsReader, id: Option<&str>) -> LevelsRead {
    read(api, reader, id).unwrap()
}
fn snapshot(read: LevelsRead) -> LevelsSnapshot {
    match read {
        LevelsRead::Snapshot(snapshot) => snapshot,
        read => panic!("expected levels snapshot, got {read:?}"),
    }
}
fn assert_authenticated_gets(api: FakeApi, count: usize) {
    let requests = api.requests();
    assert_eq!(requests.len(), count);
    for request in requests {
        assert!(request.starts_with("GET /meetings/active/levels HTTP/1.1\r\n"));
        assert!(request.contains("\r\nAuthorization: Bearer synthetic\r\n"));
    }
}

#[test]
fn not_found_is_unavailable_and_not_recording_is_idle() {
    let api = FakeApi::start(vec![
        (404, r#"{"code":"not_found"}"#.into()),
        (404, r#"{"code":"not-recording"}"#.into()),
    ]);
    let mut reader = MeetingLevelsReader::default();
    assert_eq!(state(&api, &mut reader, Some("100-1")), Unavailable);
    assert!(reader.snapshot().is_none());
    assert_eq!(state(&api, &mut reader, Some("100-1")), Idle);
    assert_authenticated_gets(api, 2);
}

#[test]
fn valid_values_and_null_ages_are_typed() {
    let mut null_ages = levels("100-1");
    null_ages["microphoneRms"] = json!(0.0);
    null_ages["systemRms"] = json!(0.0);
    null_ages["levelAgeMs"] = Value::Null;
    null_ages["soundAgeMs"] = Value::Null;
    null_ages["muted"] = json!(true);
    null_ages["warning"] = json!("digital_silence");
    let api = FakeApi::start(vec![
        (200, levels("100-1").to_string()),
        (200, null_ages.to_string()),
    ]);
    let mut reader = MeetingLevelsReader::default();
    let first = snapshot(state(&api, &mut reader, Some("100-1")));
    assert_eq!(first.recording_id, "100-1");
    assert_eq!(first.microphone_rms, 0.25);
    assert_eq!(first.system_rms, 0.5);
    assert_eq!(first.level_age_ms, Some(12));
    assert_eq!(first.sound_age_ms, Some(30));
    assert!(!first.stale && !first.muted && first.warning.is_none());
    let silent = snapshot(state(&api, &mut reader, Some("100-1")));
    assert_eq!(silent.microphone_rms, 0.0);
    assert_eq!(silent.system_rms, 0.0);
    assert_eq!(silent.level_age_ms, None);
    assert_eq!(silent.sound_age_ms, None);
    assert!(silent.muted);
    assert_eq!(silent.warning, Some(LevelWarning::DigitalSilence));
}

#[test]
fn malformed_stale_non_finite_and_out_of_range_levels_are_unavailable() {
    let mut bodies = Vec::new();
    let mut stale = levels("100-1");
    stale["stale"] = json!(true);
    bodies.push(stale.to_string());
    for (field, value) in [("microphoneRms", 1.1), ("systemRms", -0.1)] {
        let mut body = levels("100-1");
        body[field] = json!(value);
        bodies.push(body.to_string());
    }
    let mut malformed = levels("100-1");
    malformed["microphoneRms"] = json!("loud");
    bodies.push(malformed.to_string());
    let non_finite = levels("100-1").to_string().replace("0.25", "1e999");
    assert!(non_finite.contains("1e999"));
    bodies.push(non_finite);
    let count = bodies.len();
    let api = FakeApi::start(bodies.into_iter().map(|body| (200, body)).collect());
    let mut reader = MeetingLevelsReader::default();
    for _ in 0..count {
        assert_eq!(state(&api, &mut reader, Some("100-1")), Unavailable);
    }
    assert_authenticated_gets(api, count);
}

#[test]
fn recording_id_change_resets_observations() {
    let api = FakeApi::start(vec![
        (200, levels("100-1").to_string()),
        (200, levels("100-2").to_string()),
        (200, levels("100-1").to_string()),
    ]);
    let mut reader = MeetingLevelsReader::default();
    assert_eq!(
        snapshot(state(&api, &mut reader, Some("100-1"))).recording_id,
        "100-1"
    );
    assert_eq!(
        snapshot(state(&api, &mut reader, Some("100-2"))).recording_id,
        "100-2"
    );
    assert_eq!(state(&api, &mut reader, Some("100-2")), Unavailable);
    assert!(reader.snapshot().is_none());
}

#[test]
fn auth_failure_is_an_error_after_an_authenticated_get() {
    let api = FakeApi::start(vec![(401, String::new())]);
    let mut reader = MeetingLevelsReader::default();
    let error = read(&api, &mut reader, Some("100-1")).unwrap_err();
    assert!(matches!(error, HexError::Failed { .. }));
    assert!(reader.snapshot().is_none());
    assert_authenticated_gets(api, 1);
}
#[test]
fn inactive_recording_never_polls() {
    let api = FakeApi::start(Vec::new());
    let mut reader = MeetingLevelsReader::default();
    assert_eq!(state(&api, &mut reader, None), Idle);
    assert!(api.requests().is_empty());
}
