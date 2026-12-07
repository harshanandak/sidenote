//! One-time hide of Hex's floating recording pill before a Sidenote recording starts.
use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

struct IndicatorFixture {
    value: Value,
    sets: Vec<Value>,
    recording: bool,
    fail_set: bool,
}

fn indicator_caps(set: Support) -> Capabilities {
    Capabilities::from([
        (Feature::SettingsGet, Support::Supported),
        (Feature::SettingsSet, set),
    ])
}

fn seed_indicator_engine(engine: &HexEngine, set: Support) {
    let mut cache = engine.cache.lock().unwrap();
    cache.version = "test".into();
    cache.capabilities = Some(indicator_caps(set));
}

fn set_pairs(data: &Arc<Mutex<IndicatorFixture>>) -> Vec<(String, String)> {
    data.lock()
        .unwrap()
        .sets
        .iter()
        .map(|request| {
            (
                request["key"].as_str().unwrap().to_owned(),
                request["value"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn run_indicator_server(
    listener: TcpListener,
    data: Arc<Mutex<IndicatorFixture>>,
    shutdown: Arc<AtomicBool>,
) {
    listener.set_nonblocking(true).unwrap();
    while !shutdown.load(Ordering::Relaxed) {
        let Ok((stream, _)) = listener.accept() else {
            thread::sleep(Duration::from_millis(2));
            continue;
        };
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut request_line = String::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
            if request_line.is_empty() {
                request_line = line;
                continue;
            }
            if let Some((key, value)) = line.split_once(':')
                && key.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse::<usize>().unwrap();
            }
        }
        if request_line != "POST /control HTTP/1.1\r\n" {
            let _ = write!(
                reader.get_mut(),
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            continue;
        }
        assert!(length < 4096);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let request: Value = serde_json::from_slice(&body).unwrap();
        let mut fixture = data.lock().unwrap();
        let mut reply = match request["command"].as_str().unwrap() {
            "status" => {
                let mut meeting =
                    json!({"state": if fixture.recording { "recording" } else { "idle" }});
                if fixture.recording {
                    meeting["id"] = json!("7-1");
                    meeting["elapsed_seconds"] = json!(3);
                }
                json!({"status":"status","app_version":"test","model":{},"meeting":meeting,"capture":{"state":"idle"}})
            }
            "settings-get" => {
                assert_eq!(request["key"].as_str(), Some(RECORDING_INDICATOR));
                json!({"status":"settings","settings":[{"key":RECORDING_INDICATOR,"value":fixture.value.clone(),"kind":"bool","writable":true,"available":true}]})
            }
            "settings-set" => {
                fixture.sets.push(request.clone());
                if fixture.fail_set {
                    json!({"status":"error","code":"invalid-value"})
                } else {
                    fixture.value = match request["value"].as_str().unwrap() {
                        "true" => json!(true),
                        "false" => json!(false),
                        _ => fixture.value.clone(),
                    };
                    json!({"status":"done"})
                }
            }
            "meeting-record" => json!({"status":"done","changed":true}),
            other => panic!("unexpected indicator fixture command {other}"),
        };
        reply["version"] = json!(PROTOCOL);
        let reply = reply.to_string();
        write!(
            reader.get_mut(),
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            reply.len(),
            reply
        )
        .unwrap();
    }
}

fn reset_indicator(data: &Arc<Mutex<IndicatorFixture>>, value: Value) {
    let mut fixture = data.lock().unwrap();
    fixture.value = value;
    fixture.sets.clear();
    fixture.recording = false;
    fixture.fail_set = false;
}

fn run_indicator_contracts() {
    let dir = hex_dir().unwrap();
    fs::create_dir_all(&dir).unwrap();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    fs::write(
        dir.join("local-api.json"),
        json!({"port":port,"token":"synthetic"}).to_string(),
    )
    .unwrap();
    let data = Arc::new(Mutex::new(IndicatorFixture {
        value: json!(true),
        sets: Vec::new(),
        recording: false,
        fail_set: false,
    }));
    let shutdown = Arc::new(AtomicBool::new(false));
    let worker = thread::spawn({
        let (data, shutdown) = (data.clone(), shutdown.clone());
        move || run_indicator_server(listener, data, shutdown)
    });
    let engine = HexEngine::new();
    seed_indicator_engine(&engine, Support::Supported);
    let record_caps = Capabilities::from([(Feature::RecordStart, Support::Supported)]);
    let marker_path = |root: &tempfile::TempDir| {
        crate::core::Config::load_in(root.path())
            .unwrap()
            .hex_recording_indicator_hidden
    };

    assert!(engine.hide_recording_indicator().unwrap());
    assert_eq!(
        set_pairs(&data),
        [(RECORDING_INDICATOR.to_owned(), "false".to_owned())]
    );

    reset_indicator(&data, json!(true));
    let once = tempfile::tempdir().unwrap();
    assert!(engine.ensure_recording_indicator_hidden(once.path()));
    assert!(marker_path(&once));
    assert_eq!(set_pairs(&data).len(), 1);
    assert!(engine.ensure_recording_indicator_hidden(once.path()));
    assert_eq!(set_pairs(&data).len(), 1);

    seed_indicator_engine(&engine, Support::Unsupported);
    reset_indicator(&data, json!(true));
    let unsupported = tempfile::tempdir().unwrap();
    assert!(!engine.hide_recording_indicator().unwrap());
    assert!(set_pairs(&data).is_empty());
    assert!(!engine.ensure_recording_indicator_hidden(unsupported.path()));
    assert!(!marker_path(&unsupported));
    seed_indicator_engine(&engine, Support::Supported);

    reset_indicator(&data, json!(false));
    let already = tempfile::tempdir().unwrap();
    assert!(!engine.hide_recording_indicator().unwrap());
    assert!(set_pairs(&data).is_empty());
    assert!(engine.ensure_recording_indicator_hidden(already.path()));
    assert!(marker_path(&already));

    reset_indicator(&data, json!(true));
    data.lock().unwrap().recording = true;
    assert!(!engine.hide_recording_indicator().unwrap());
    assert!(set_pairs(&data).is_empty());
    data.lock().unwrap().recording = false;

    reset_indicator(&data, json!(true));
    data.lock().unwrap().fail_set = true;
    assert!(matches!(
        engine.hide_recording_indicator(),
        Err(HexError::Failed { .. })
    ));
    let failed = tempfile::tempdir().unwrap();
    assert!(!engine.ensure_recording_indicator_hidden(failed.path()));
    assert!(!marker_path(&failed));
    assert!(matches!(
        engine.record_start(None, &record_caps),
        StartOutcome::Accepted
    ));
    data.lock().unwrap().fail_set = false;

    shutdown.store(true, Ordering::Relaxed);
    worker.join().unwrap();
}

#[test]
fn hide_indicator_contracts_through_hex_settings_api() {
    if std::env::var_os("SIDENOTE_INDICATOR_TEST").is_some() {
        run_indicator_contracts();
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "hex_engine::indicator_tests::hide_indicator_contracts_through_hex_settings_api",
            "--nocapture",
        ])
        .env("SIDENOTE_INDICATOR_TEST", "1")
        .env("SIDENOTE_DATA_DIR", root.path().join("data"))
        .spawn()
        .expect("spawn isolated indicator test");
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        if let Some(status) = child.try_wait().expect("poll isolated indicator child") {
            assert!(status.success(), "isolated indicator test failed: {status}");
            return;
        }
        if Instant::now() >= deadline {
            child.kill().ok();
            child.wait().ok();
            panic!("isolated indicator child exceeded its deadline");
        }
        thread::sleep(Duration::from_millis(20));
    }
}
