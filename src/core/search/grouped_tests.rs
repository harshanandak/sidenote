use super::{
    SearchCaps, SearchGroups, SearchSource, SearchTarget, grouped_search, index_tests::meeting,
    search,
};
use crate::core::Meeting;

const CAPS: SearchCaps = SearchCaps {
    meetings: 10,
    transcript: 10,
    notes: 10,
    tasks: 10,
};

fn fixture() -> Meeting {
    meeting("m", "Needle", "needle", "é needle", "needle", "needle")
}

#[test]
fn all_sources_and_legacy_precedence() {
    let catalog = [fixture()];
    let groups = grouped_search(&catalog, "needle", CAPS);
    assert_eq!(groups.meetings.len(), 2);
    assert_eq!(groups.meetings[0].target, SearchTarget::Title);
    assert_eq!(
        groups.meetings[1].target,
        SearchTarget::Summary { block: 0 }
    );
    assert_eq!(groups.notes.len(), 1);
    assert_eq!(groups.notes[0].target, SearchTarget::Notes { offset: 3 });
    assert_eq!(groups.transcript.len(), 1);
    assert_eq!(
        groups.transcript[0].target.source(),
        SearchSource::Transcript
    );
    for hit in groups
        .meetings
        .iter()
        .chain(&groups.notes)
        .chain(&groups.transcript)
    {
        assert_eq!(hit.meeting_id, "m");
    }
    let legacy = search(&catalog, "needle");
    assert_eq!(legacy.len(), 1);
    assert_eq!(legacy[0].source, SearchSource::Title);
    assert_eq!(legacy[0].meeting_id, "m");
    assert_eq!(legacy[0].snippet.text, "Needle");
    assert_eq!(legacy[0].snippet.matches.first(), Some(&(0..6)));
}

#[test]
fn line_identity_survives_missing_and_duplicate_times() {
    let mut m = fixture();
    let times = [None, None, Some(42), Some(42)];
    m.lines = times
        .map(|seconds| {
            let mut line = m.lines[0].clone();
            line.seconds = seconds;
            line
        })
        .into();
    let groups = grouped_search(&[m], "needle", CAPS);
    assert_eq!(groups.transcript.len(), times.len());
    for (line, seconds) in times.into_iter().enumerate() {
        assert_eq!(
            groups.transcript[line].target,
            SearchTarget::Transcript {
                line,
                seconds,
                speaker: false
            }
        );
    }
}

#[test]
fn original_byte_ranges_after_case_expansion() {
    let mut m = fixture();
    m.notes = "é İ i".into();
    let groups = grouped_search(&[m], "i", CAPS);
    assert_eq!(groups.notes[0].matches, vec![3..5, 6..7]);
    assert_eq!(groups.notes[0].target, SearchTarget::Notes { offset: 3 });
}

#[test]
fn blank_queries_and_independent_catalog_caps() {
    let catalog = [
        fixture(),
        meeting("second", "needle", "", "needle", "needle", "needle"),
    ];
    for query in ["", "  "] {
        assert_eq!(
            grouped_search(&catalog, query, CAPS),
            SearchGroups::default()
        );
    }
    let groups = grouped_search(
        &catalog,
        "needle",
        SearchCaps {
            meetings: 1,
            transcript: 0,
            notes: 2,
            tasks: 0,
        },
    );
    assert_eq!(groups.meetings.len(), 1);
    assert!(groups.transcript.is_empty());
    assert_eq!(groups.notes.len(), 2);
    assert_eq!(groups.notes[1].meeting_id, "second");
}

#[test]
fn tasks_match_filter_fields_and_preserve_meeting_groups() {
    use super::{TaskField, grouped_search_with_tasks};
    use crate::core::{ManualTask, Overrides, Todo, build_tasks, diary};
    let mut m = fixture();
    m.summary.todo.push(Todo {
        task: "needle".into(),
        id: "row".into(),
        ..Default::default()
    });
    let catalog = [m];
    let overrides = Overrides {
        manual: vec![ManualTask {
            id: "one".into(),
            task: "original".into(),
            title: Some("\u{e9} Needle".into()),
            description: Some("details".into()),
            owner: Some("Mira".into()),
            project: Some("Atlas".into()),
            ..Default::default()
        }],
        ..Default::default()
    };
    let tasks = build_tasks(
        &catalog,
        &Default::default(),
        &crate::core::Projects {
            projects: vec!["Atlas".into()],
            ..Default::default()
        },
        &overrides,
        &Default::default(),
    );
    let search = |query, caps| grouped_search_with_tasks(&catalog, &tasks, query, caps);
    for (query, field) in [
        ("details", TaskField::Description),
        ("original", TaskField::Original),
        ("mira", TaskField::Owner),
        ("atlas", TaskField::Project),
        ("mira atlas", TaskField::Owner),
    ] {
        let groups = search(query, CAPS);
        assert_eq!(groups.tasks.len(), 1);
        assert_eq!(groups.tasks[0].field, field);
    }
    let mut groups = search("needle", CAPS);
    let hits = std::mem::take(&mut groups.tasks);
    assert_eq!(groups, grouped_search(&catalog, "needle", CAPS));
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].field, TaskField::Title);
    assert_eq!(hits[0].matches.first(), Some(&(3..9)));
    assert!(tasks[0].manual && !tasks[1].manual);
    for (hit, task) in hits.iter().zip(&tasks) {
        assert_eq!(hit.route, diary::task_route(task));
        assert_eq!(hit.stable_id, task.stable_id);
        assert_eq!(hit.text, task.task);
    }
    assert_eq!(
        search("needle", SearchCaps { tasks: 1, ..CAPS }).tasks,
        hits[..1]
    );
    assert_eq!(search("  ", CAPS), SearchGroups::default());
    assert!(search("mira missing", CAPS).tasks.is_empty());
}
