use super::*;

#[test]
fn maintenance_status_requires_explicit_states_and_preparation() {
    let reply = json!({"status":"status","app_version":"1.2.3","meeting":{"state":"idle"},
        "capture":{"state":"idle"},"model":{"preparing":null}});
    let engine = HexEngine::new();
    assert!(engine.parse_maintenance_status(reply.clone()).is_ok());
    for (object, field) in [
        ("meeting", "state"),
        ("capture", "state"),
        ("model", "preparing"),
    ] {
        let mut broken = reply.clone();
        broken[object].as_object_mut().unwrap().remove(field);
        assert!(engine.parse_maintenance_status(broken.clone()).is_err());
        broken[object][field] = json!(42);
        assert!(engine.parse_maintenance_status(broken).is_err());
    }
}
