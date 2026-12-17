use super::*;
use crate::ui::{
    kit::{
        segmented::{SegmentedVariant, segment, segment_label, segmented_track},
        switch::switch,
        tabs::{tab, tabs_row},
    },
    theme,
};
use rune::{Cx, Env, Runtime, col, text::TextSystem};

const FRAME: f64 = 1.0 / 60.0;

#[derive(Default)]
struct Demo {
    second: bool,
    open: bool,
}

type View = fn(&Demo, &mut Cx<Demo>) -> El;

/// `settle_all` lands the next commit, so a frame must use it up before a test acts.
fn runtime(view: View) -> Runtime<Demo> {
    let text = TextSystem::new(theme::fonts(), (theme::SANS, "Inter"));
    let mut rt = Runtime::with_text(Demo::default(), view, (400.0, 300.0), Env::default(), text);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.0);
    rt
}

/// Changes the state as a press would: the commit is allowed to animate.
fn act(rt: &mut Runtime<Demo>, change: fn(&mut Demo)) {
    rt.update(move |s, tx| {
        tx.animated();
        change(s);
    });
    rt.frame(0.0);
}

/// Frames until the window stops asking for them.
fn frames_to_idle(rt: &mut Runtime<Demo>) -> usize {
    (1..=120)
        .find(|_| !rt.frame(FRAME))
        .expect("motion never settles")
}

fn rect(rt: &Runtime<Demo>, key: &str) -> [f32; 4] {
    rt.presented(key).unwrap_or_else(|| panic!("{key}")).0
}

fn tabs_view(s: &Demo, _: &mut Cx<Demo>) -> El {
    let p = theme::palette(false);
    col().child(tabs_row([
        tab("demo", "Summary", None::<String>, !s.second, p).key("first"),
        tab("demo", "Transcript", None::<String>, s.second, p).key("second"),
    ]))
}

fn segments_view(s: &Demo, _: &mut Cx<Demo>) -> El {
    let p = theme::palette(false);
    let v = SegmentedVariant::Regular;
    let one =
        |name, on, key| segment("demo", segment_label(name, on, v, p), None, on, v, p).key(key);
    col().child(segmented_track(
        [
            one("Summary", !s.second, "first"),
            one("Transcript", s.second, "second"),
        ],
        v,
        p,
    ))
}

#[test]
fn the_selected_pill_slides_to_the_new_item_then_the_window_idles() {
    for view in [tabs_view as View, segments_view] {
        let mut rt = runtime(view);
        let from = rect(&rt, "demo-selected");
        assert_eq!(from, rect(&rt, "first"));
        act(&mut rt, |s| s.second = true);
        rt.frame(FRAME * 3.0);
        let mid = rect(&rt, "demo-selected");
        let to = rect(&rt, "second");
        assert!(
            mid[0] > from[0] && mid[0] < to[0],
            "{from:?} {mid:?} {to:?}"
        );
        let frames = frames_to_idle(&mut rt);
        assert!(frames < 40, "{frames} frames");
        assert_eq!(rect(&rt, "demo-selected"), rect(&rt, "second"));
        assert!(!rt.frame(FRAME), "a settled window must not ask for frames");
    }
}

#[test]
fn reduced_motion_never_slides_the_pill() {
    let mut rt = runtime(tabs_view);
    rt.set_system_reduced_motion(true);
    act(&mut rt, |s| s.second = true);
    assert_eq!(rect(&rt, "demo-selected"), rect(&rt, "second"));
    frames_to_idle(&mut rt);
}

#[test]
fn the_switch_knob_glides_and_settles() {
    let mut rt = runtime(|s, _| col().child(switch(s.second, theme::palette(false)).key("switch")));
    let knob = |rt: &Runtime<Demo>| {
        let all = rt.elements();
        let track = all
            .iter()
            .find(|e| e.key.as_deref() == Some("switch"))
            .expect("switch")
            .path
            .clone();
        all.iter()
            .find(|e| e.path.starts_with(&format!("{track}/")))
            .expect("knob")
            .rect[0]
    };
    let off = knob(&rt);
    act(&mut rt, |s| s.second = true);
    frames_to_idle(&mut rt);
    assert_eq!(knob(&rt) - off, 14.0);
}

#[test]
fn a_new_page_is_readable_at_once_and_the_old_one_is_gone() {
    let mut rt = runtime(|s, _| {
        let key = if s.second { "route-b" } else { "route-a" };
        col().w_full().h_full().child(
            col()
                .key(key)
                .w_full()
                .grow(1.0)
                .transition(route())
                .child(el().key("body").size(40.0, 40.0)),
        )
    });
    act(&mut rt, |s| s.second = true);
    rt.frame(FRAME);
    assert!(rt.presented("route-a").is_none(), "two pages laid out");
    let (first, opacity) = rt.presented("route-b").expect("new page");
    assert!((0.4..1.0).contains(&opacity), "{opacity}");
    assert!(first[1] > 0.0 && first[1] <= 4.0, "{first:?}");
    let frames = frames_to_idle(&mut rt);
    assert!(frames < 40, "{frames} frames");
    assert_eq!(rt.presented("route-b").expect("new page").1, 1.0);
}

#[test]
fn overlays_play_both_ways_and_leave_nothing_running() {
    fn overlay(t: Transition) -> El {
        el().key("overlay")
            .absolute(0.0, 0.0)
            .size(100.0, 60.0)
            .transition(t)
    }
    let views: [View; 5] = [
        |s, _| col().children(s.open.then(|| overlay(dialog()))),
        |s, _| col().children(s.open.then(|| overlay(scrim()))),
        |s, _| col().children(s.open.then(|| overlay(popover(Side::Bottom, Align::End)))),
        |s, _| col().children(s.open.then(|| overlay(toast()))),
        |s, _| col().children(s.open.then(|| overlay(drawer()))),
    ];
    for (index, view) in views.into_iter().enumerate() {
        let mut rt = runtime(view);
        act(&mut rt, |s| s.open = true);
        let enter = frames_to_idle(&mut rt);
        assert_eq!(rt.presented("overlay").expect("open").1, 1.0, "{index}");
        act(&mut rt, |s| s.open = false);
        rt.frame(FRAME);
        assert!(
            rt.presented("overlay").is_some(),
            "{index} left without an exit"
        );
        let exit = frames_to_idle(&mut rt);
        assert!(rt.presented("overlay").is_none(), "{index} never left");
        assert!(
            enter < 60 && exit <= enter,
            "{index}: {enter} in, {exit} out"
        );
    }
}

#[test]
fn exits_never_outlast_entrances_and_nothing_bounces() {
    for pair in [
        Motion::POPOVER,
        Motion::DIALOG,
        Motion::TOAST,
        Motion::PANEL,
    ] {
        assert!(pair.exit.duration < pair.enter.duration);
        assert_eq!((pair.enter.bounce, pair.exit.bounce), (0.0, 0.0));
    }
}

#[test]
fn a_popover_grows_from_the_corner_at_its_trigger() {
    for (side, align, corner) in [
        (Side::Bottom, Align::Start, (0.0, 0.0)),
        (Side::Bottom, Align::End, (1.0, 0.0)),
        (Side::Top, Align::Center, (0.5, 1.0)),
        (Side::Left, Align::Start, (1.0, 0.0)),
        (Side::Right, Align::End, (0.0, 1.0)),
    ] {
        let at = trigger_corner(side, align);
        assert_eq!((at.x, at.y), corner, "{side:?} {align:?}");
    }
}
