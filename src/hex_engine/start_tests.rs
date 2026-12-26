use super::*;

fn pin_caps(support: Option<Support>) -> Capabilities {
    let mut caps = Capabilities::new();
    if let Some(support) = support {
        caps.insert(Feature::ConfirmedStartId, support);
    }
    caps
}

#[test]
fn recording_ids_reject_empty_paths_and_overlong_names() {
    for id in ["300-3", "100-1", "0-0", "123", "1-2-3"] {
        assert!(HexEngine::valid_recording_id(id), "{id}");
    }
    let hundred = format!("{}-3", "9".repeat(98));
    assert_eq!(hundred.len(), 100);
    assert!(HexEngine::valid_recording_id(&hundred));
    let hundred_one = format!("{}-3", "9".repeat(99));
    assert_eq!(hundred_one.len(), 101);
    for id in [
        "",
        "bad",
        "300/3",
        "300-3/../4",
        "../300-3",
        "..",
        "300 3",
        hundred_one.as_str(),
    ] {
        assert!(!HexEngine::valid_recording_id(id), "{id}");
    }
}

#[test]
fn start_reply_id_parses_only_with_a_confirmed_start_pin() {
    let parse = |reply: &Value, support: Option<Support>| {
        HexEngine::confirmed_start_id(reply, &pin_caps(support))
    };
    let reply = json!({"version": PROTOCOL, "status": "done", "changed": true, "id": "300-3"});
    assert_eq!(
        parse(&reply, Some(Support::Supported)).as_deref(),
        Some("300-3")
    );
    for support in [None, Some(Support::Unknown), Some(Support::Unsupported)] {
        assert_eq!(parse(&reply, support), None, "{support:?}");
    }
    let missing = json!({"version": PROTOCOL, "status": "done", "changed": true});
    assert_eq!(parse(&missing, Some(Support::Supported)), None);
    let long = "9".repeat(101);
    for bad in ["", "../300-3", "300/3", "bad", long.as_str()] {
        let reply = json!({"version": PROTOCOL, "status": "done", "changed": true, "id": bad});
        assert_eq!(parse(&reply, Some(Support::Supported)), None, "{bad}");
    }
}

#[test]
fn confirmed_start_reads_cached_pin_support_without_probing() {
    for (support, want) in [
        (Some(Support::Supported), true),
        (Some(Support::Unsupported), false),
        (None, false),
    ] {
        let engine = HexEngine::new();
        engine.cache.lock().unwrap().capabilities = Some(pin_caps(support));
        assert_eq!(engine.confirmed_start(), want, "{support:?}");
        assert_eq!(engine.confirmed_start_cached(), want, "{support:?}");
    }
}
