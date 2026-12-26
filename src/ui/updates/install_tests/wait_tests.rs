use super::*;
use sidenote::updates::InstallRefusal;
use std::time::{Duration, Instant};

fn ready_rt() -> rune::Runtime<State> {
    let mut rt = ready_card();
    rt.update(|s, _| {
        s.updates.channel = Channel::Dev;
        s.updates.status.version = "0.2.0".into();
        s.updates.status.channel = Some("dev".into());
    });
    rt.frame(0.0);
    rt
}

fn queue_result(rt: &mut rune::Runtime<State>, result: Result<(), InstallRefusal>) {
    rt.update(|s, _| {
        while s.events_rx.try_recv().is_ok() {}
        s.updates.test_installers.push_back(Box::new(|_| result));
    });
}

fn press_and_finish(rt: &mut rune::Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap();
    rt.pointer_move(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    drain_finished(rt);
}

fn drain_finished(rt: &mut rune::Runtime<State>) {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "timed out waiting for update completion");
        let ev = rt.state.events_rx.recv_timeout(left).unwrap();
        let done = matches!(ev, Event::UpdateFinished(_));
        rt.update(|s, _| s.apply_event(ev));
        if done {
            break;
        }
    }
    rt.settle_all();
    rt.frame(0.0);
}

fn has_text(rt: &rune::Runtime<State>, text: &str, role: Option<&str>) -> bool {
    rt.elements()
        .into_iter()
        .any(|e| e.text.as_deref() == Some(text) && role.is_none_or(|r| e.role == r))
}

#[test]
fn jobs_refusal_shows_waiting_reason_without_auto_retry_promise() {
    let mut rt = ready_rt();
    let reason = "Waiting for Notes catch-up in the listener (meeting scan, 4 s).";
    queue_result(&mut rt, Err(InstallRefusal::Activity(reason.into())));
    press_and_finish(&mut rt, "update-install");
    assert!(has_text(&rt, "Waiting to install 0.2.0", Some("status")));
    assert!(has_text(&rt, reason, Some("status")));
    assert!(rt.find("update-retry").is_some());
    assert!(
        !rt.elements()
            .into_iter()
            .filter_map(|e| e.text)
            .any(|t| t.contains("retry automatically"))
    );
}

#[test]
fn refusal_with_not_ready_listener_preserves_both() {
    let mut rt = ready_rt();
    rt.update(|s, _| s.listener_finished(Err("Listener offline".into())));
    let reason = "Waiting for Ask in Sidenote (3 s).";
    queue_result(&mut rt, Err(InstallRefusal::Activity(reason.into())));
    press_and_finish(&mut rt, "update-install");
    assert!(!rt.state.updates.listener.ready);
    assert_eq!(
        rt.state.updates.listener.error.as_deref(),
        Some("Listener offline")
    );
    assert!(has_text(&rt, reason, Some("status")));
}

#[test]
fn feed_refresh_keeps_refusal_and_stale_result_is_ignored() {
    let mut rt = ready_rt();
    let reason = "Waiting for Notes worker in Sidenote (5 s).";
    queue_result(&mut rt, Err(InstallRefusal::Activity(reason.into())));
    press_and_finish(&mut rt, "update-install");
    rt.update(|s, _| {
        s.apply_event(Event::Update(Status {
            channel: Some("dev".into()),
            phase: Phase::Checking,
            ..Default::default()
        }));
        s.apply_event(Event::Update(Status {
            channel: Some("dev".into()),
            version: "0.2.0".into(),
            phase: Phase::Ready,
            ..Default::default()
        }));
    });
    rt.frame(0.0);
    assert!(has_text(&rt, reason, Some("status")));
    rt.update(|s, _| {
        s.apply_event(Event::UpdateFinished(Err(InstallFailure::Refused(
            InstallProblem {
                channel: Channel::Stable,
                version: "0.1.0".into(),
                refusal: InstallRefusal::ApplyFailed,
            },
        ))));
        s.apply_event(Event::UpdateFinished(Ok(Status {
            channel: Some("stable".into()),
            version: "0.1.0".into(),
            phase: Phase::Idle,
            ..Default::default()
        })));
    });
    rt.frame(0.0);
    assert_eq!(rt.state.updates.status.version, "0.2.0");
    assert!(has_text(&rt, reason, Some("status")));
    rt.update(|s, _| {
        s.apply_event(Event::Update(Status {
            channel: Some("dev".into()),
            version: "0.3.0".into(),
            phase: Phase::Ready,
            ..Default::default()
        }));
    });
    rt.frame(0.0);
    assert_eq!(rt.state.updates.active_refusal(), None);
}

#[test]
fn keyboard_focus_and_terminal_error_try_again() {
    let mut rt = ready_rt();
    queue_result(&mut rt, Err(InstallRefusal::ApplyFailed));
    press_and_finish(&mut rt, "update-install");
    let err = InstallRefusal::ApplyFailed.message();
    assert!(has_text(&rt, "Could not install 0.2.0", Some("status")));
    assert!(has_text(&rt, err, Some("alert")));
    let mut focused = false;
    for _ in 0..12 {
        rt.key(rune::Key::Tab.into());
        rt.frame(0.016);
        if rt
            .elements()
            .into_iter()
            .any(|e| e.focused && e.key.as_deref() == Some("update-retry"))
        {
            focused = true;
            break;
        }
    }
    assert!(focused, "update-retry must be keyboard focusable");
    queue_result(&mut rt, Err(InstallRefusal::Storage));
    rt.key(rune::Key::Enter.into());
    drain_finished(&mut rt);
    assert!(has_text(
        &rt,
        InstallRefusal::Storage.message(),
        Some("alert")
    ));
}

fn narrow_menu_rt() -> rune::Runtime<State> {
    crate::test_paths::isolate();
    let detect = hex::SKIP_INSTALL_DETECT.replace(true);
    let mut state = State::new();
    hex::SKIP_INSTALL_DETECT.set(detect);
    state.updates.channel = Channel::Dev;
    state.updates.status.phase = Phase::Ready;
    state.updates.status.version = "0.2.0".into();
    state.updates.status.channel = Some("dev".into());
    state.nav.profile_menu = true;
    let view = |s: &State, _: &mut rune::Cx<State>| {
        let mut layer = Vec::new();
        let page = crate::ui::theme::palette(false);
        let side = crate::ui::theme::sidebar_palette(false, page);
        let bar = crate::ui::nav::sidebar(s, side, page, true, &mut layer);
        col().child(bar).children(layer)
    };
    let mut rt = rune::Runtime::new(state, view, (360.0, 800.0), rune::Env::default());
    rt.frame(0.0);
    rt
}

#[test]
fn profile_menu_reaches_waiting_and_error_reason_at_narrow_width() {
    for (refusal, heading, role) in [
        (
            InstallRefusal::Activity("Waiting for Ask in Sidenote (8 s).".into()),
            "Waiting to install 0.2.0",
            "status",
        ),
        (
            InstallRefusal::ApplyFailed,
            "Could not install 0.2.0",
            "alert",
        ),
    ] {
        let text = refusal.message().to_string();
        let mut rt = narrow_menu_rt();
        rt.update(|s, _| {
            s.updates.status.error = Some(text.clone());
            s.updates.refusal = Some(InstallProblem {
                channel: Channel::Dev,
                version: "0.2.0".into(),
                refusal,
            });
        });
        rt.frame(0.0);
        assert!(has_text(&rt, heading, None));
        assert!(has_text(&rt, &text, Some(role)));
        let (x, y) = rt.find("profile-update").unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.settle_all();
        assert!(!rt.state.nav.profile_menu);
        assert!(rt.state.on_hex());
        assert_eq!(rt.state.hex.section, hex::Section::Updates);
    }
}

#[test]
fn long_multiple_job_reason_stays_visible_at_narrow_width() {
    let reason = "Waiting for Notes catch-up in the listener (meeting scan, 12 s); Notes worker in the notes helper (enqueue, 45 s); Ask in Sidenote (2 min); and 3 more.";
    let mut rt = narrow_menu_rt();
    rt.update(|s, _| {
        s.updates.status.error = Some(reason.into());
        s.updates.refusal = Some(InstallProblem {
            channel: Channel::Dev,
            version: "0.2.0".into(),
            refusal: InstallRefusal::Activity(reason.into()),
        });
    });
    rt.frame(0.0);
    assert!(has_text(&rt, reason, Some("status")));
    let mut settings = ready_rt();
    settings.update(|s, _| {
        s.app_w.set(360.0);
        s.narrow.set(true);
    });
    queue_result(&mut settings, Err(InstallRefusal::Activity(reason.into())));
    press_and_finish(&mut settings, "update-install");
    assert!(has_text(&settings, reason, Some("status")));
    assert!(settings.find("update-retry").is_some());
}

#[test]
fn review_scenes_show_reasons_without_starting_updater() {
    for (refusal, heading, role) in [
        (
            InstallRefusal::Activity(
                "Waiting for Notes catch-up in the listener (meeting scan, 12 s).".into(),
            ),
            "Waiting to install 0.2.0",
            "status",
        ),
        (
            InstallRefusal::ApplyFailed,
            "Could not install 0.2.0",
            "alert",
        ),
    ] {
        let expected = refusal.message().to_string();
        let mut rt = ready_card();
        rt.update(|s, _| {
            while s.events_rx.try_recv().is_ok() {}
            refusal_scene(s, refusal);
        });
        rt.frame(0.0);
        assert!(rt.state.updates.scene);
        assert!(!rt.state.updates.applying);
        assert!(has_text(&rt, heading, Some("status")));
        assert!(has_text(&rt, &expected, Some(role)));
        let (x, y) = rt.find("update-retry").unwrap();
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.settle_all();
        assert!(!rt.state.updates.applying);
        assert!(rt.state.events_rx.try_recv().is_err());
    }
}
