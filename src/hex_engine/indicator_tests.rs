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
}
fn indicator_caps(set: Support) -> Capabilities {
    Capabilities::from([
        (Feature::SettingsGet, Support::Supported),
        (Feature::SettingsSet, set),
    ])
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
        let mut length = 0;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
            if let Some((key, value)) = line.split_once(':')
                && key.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse::<usize>().unwrap();
            }
        }
        assert!(length < 4096);
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let request: Value = serde_json::from_slice(&body).unwrap();
        let mut fixture = data.lock().unwrap();
        let mut reply = match request["command"].as_str().unwrap() {
            "status" => {
                json!({"status":"status","app_version":"test","model":{},"meeting":{"state":"idle"},"capture":{"state":"idle"}})
            }
            "settings-get" => {
                assert_eq!(request["key"].as_str(), Some(RECORDING_INDICATOR));
                json!({"status":"settings","settings":[{"key":RECORDING_INDICATOR,"value":fixture.value.clone(),"kind":"bool","writable":true,"available":true}]})
            }
            "settings-set" => {
                fixture.sets.push(request.clone());
                fixture.value = match request["value"].as_str().unwrap() {
                    "true" => json!(true),
                    "false" => json!(false),
                    _ => fixture.value.clone(),
                };
                json!({"status":"done"})
            }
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
    }));
    let shutdown = Arc::new(AtomicBool::new(false));
    let worker = thread::spawn({
        let (data, shutdown) = (data.clone(), shutdown.clone());
        move || run_indicator_server(listener, data, shutdown)
    });
    let engine = HexEngine::new();
    let supported = indicator_caps(Support::Supported);
    let unsupported = indicator_caps(Support::Unsupported);
    let marked = |root: &tempfile::TempDir| {
        crate::core::Config::load_in(root.path())
            .unwrap()
            .hex_recording_indicator_hidden
    };
    assert!(engine.hide_recording_indicator(&supported).unwrap());
    assert_eq!(data.lock().unwrap().sets.len(), 1);
    assert_eq!(
        data.lock().unwrap().sets[0]["key"].as_str(),
        Some(RECORDING_INDICATOR)
    );
    assert_eq!(
        data.lock().unwrap().sets[0]["value"].as_str(),
        Some("false")
    );
    data.lock().unwrap().value = json!(true);
    data.lock().unwrap().sets.clear();
    let once = tempfile::tempdir().unwrap();
    assert!(engine.ensure_recording_indicator_hidden(once.path(), &supported));
    assert!(marked(&once));
    assert_eq!(data.lock().unwrap().sets.len(), 1);
    assert!(engine.ensure_recording_indicator_hidden(once.path(), &supported));
    assert_eq!(data.lock().unwrap().sets.len(), 1);
    data.lock().unwrap().value = json!(true);
    data.lock().unwrap().sets.clear();
    let blocked = tempfile::tempdir().unwrap();
    assert!(!engine.hide_recording_indicator(&unsupported).unwrap());
    assert!(data.lock().unwrap().sets.is_empty());
    assert!(!engine.ensure_recording_indicator_hidden(blocked.path(), &unsupported));
    assert!(!marked(&blocked));
    data.lock().unwrap().value = json!(false);
    data.lock().unwrap().sets.clear();
    let already = tempfile::tempdir().unwrap();
    assert!(!engine.hide_recording_indicator(&supported).unwrap());
    assert!(data.lock().unwrap().sets.is_empty());
    assert!(engine.ensure_recording_indicator_hidden(already.path(), &supported));
    assert!(marked(&already));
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
