//! Measures whether the passage that answers a question is in the Ask-all prompt. It says
//! nothing about what a model then writes.
use super::*;
use crate::core::Summary;
use chrono::{DateTime, Local, TimeZone};

const CASES: [(&str, &str); 18] = [
    ("Which database won for Cedar?", "Cedar chose SQLite."),
    (
        "Who owns the Atlas checklist?",
        "Jaya owns the Atlas checklist.",
    ),
    (
        "What date did we set for Birch?",
        "Birch ships on 19 December.",
    ),
    (
        "What did we decide about Aurora seats?",
        "The Aurora pilot is capped at 37 seats.",
    ),
    (
        "What did Meera promise last week?",
        "Meera promised nine samples.",
    ),
    (
        "What did Mira promise for Orion?",
        "Mira promised Orion a green case.",
    ),
    (
        "Who signed off the copper order?",
        "Dev signed off the copper order.",
    ),
    (
        "What was the final Nimbus decision?",
        "Nimbus decision reversed, keep the old logo.",
    ),
    (
        "What did Priya agree to send?",
        "Priya agreed to send the red proofs.",
    ),
    (
        "What changed for Quill on 2026-12-08?",
        "Quill moved to bay 14.",
    ),
    ("बजट कितना था?", "बजट सात लाख था।"),
    ("బడ్జెట్ ఎంత?", "బడ్జెట్ ఐదు లక్షలు."),
    (
        "What did we choose for the Falcon adapter?",
        "Falcon adapter will use USB-C.",
    ),
    ("How many crates for Delta?", "Delta gets sixteen crates."),
    (
        "Which supplier did we pick for Lotus?",
        "Lotus supplier is Blue Pine.",
    ),
    ("When is the Kite handoff?", "Kite handoff is Tuesday noon."),
    (
        "Who will call the Amber courier?",
        "Nila will call the Amber courier.",
    ),
    (
        "What was the final Harbor vote?",
        "Harbor vote passed six to two.",
    ),
];

fn asked(text: &str) -> Vec<Message> {
    vec![Message {
        role: "user".into(),
        text: text.into(),
        ..Default::default()
    }]
}

fn meeting(start: DateTime<Local>, title: &str, context: &str, transcript: String) -> Meeting {
    let id = format!("{}-1", start.timestamp_millis());
    let summary = Summary {
        title: title.into(),
        context: vec![context.into()],
        ..Default::default()
    };
    Meeting {
        folder: PathBuf::from(format!("synthetic/{id}")),
        device: None,
        source_device_id: None,
        id,
        title: title.into(),
        diary_title: title.into(),
        summary_raw: serde_json::to_string(&summary).unwrap(),
        summary,
        draft_raw: String::new(),
        transcript_raw: transcript,
        routed: None,
        routed_revision: String::new(),
        summary_language: None,
        notes_freshness: Default::default(),
        notes: String::new(),
        lines: Vec::new().into(),
        started: Some(start),
        minutes: Some(30),
        export_path: None,
        tags: Vec::new(),
        search: String::new(),
    }
}

fn context_of(meetings: &[Meeting]) -> AllContext {
    all_context(
        meetings,
        &[],
        &Pipeline::default(),
        &Projects::default(),
        NaiveDate::from_ymd_opt(2026, 12, 17).unwrap(),
        CONTEXT_CAP,
    )
}

fn prompt_for(state: &Path, context: &AllContext, question: &str, materialize: bool) -> String {
    let (prompt, _lease) =
        prepare_prompt_in(state, "RULES", context, &asked(question), materialize).unwrap();
    prompt.full()
}

fn block_of<'a>(prompt: &'a str, id: &str) -> &'a str {
    let marker = format!("=== Meeting {id} ===\n");
    let body = prompt.split("</meetings>").next().unwrap();
    let (_, rest) = body.split_once(marker.as_str()).unwrap();
    rest.split("=== Meeting ").next().unwrap()
}

/// Whether a passage reached the prompt: in its meeting's block, or as a line cited with that
/// meeting's id and time.
fn reached(prompt: &str, id: &str, passage: &str) -> bool {
    let cited = passage.strip_prefix('[').and_then(|rest| {
        let (stamp, _) = rest.split_once(']')?;
        Some(format!("[[{id}@{}]] {passage}\n", short(stamp)))
    });
    block_of(prompt, id).contains(passage) || cited.is_some_and(|line| prompt.contains(&line))
}

/// Eighteen meetings that compete on every question, and the passage that answers each one.
/// The first three answers are in summaries; the rest are only in a transcript, the last three
/// at the end of a one, two and three hour call.
fn corpus() -> (Vec<Meeting>, Vec<String>) {
    use std::fmt::Write;
    let mut meetings = Vec::new();
    let mut gold = Vec::new();
    for (i, &(_, fact)) in CASES.iter().enumerate() {
        let day = 17 - i.min(16) as u32;
        let start = Local
            .with_ymd_and_hms(2026, 12, day, 12, 59 - i as u32, 0)
            .single()
            .unwrap();
        let context = if i < 3 { fact } else { "Discussed delivery." };
        let mut transcript =
            String::from("[00:00:01] Lee (English): Aurora and Nimbus are on the agenda.\n");
        let end = if i >= 15 {
            (i - 14) * 3600 - 120
        } else {
            600 + i
        };
        if i >= 15 {
            for s in (5..end).step_by(3) {
                writeln!(
                    transcript,
                    "[{:02}:{:02}:{:02}] Lee (English): Routine status update pending further review.",
                    s / 3600,
                    s / 60 % 60,
                    s % 60
                )
                .unwrap();
            }
        }
        let lang = match i {
            10 => "Hindi",
            11 => "Telugu",
            _ => "English",
        };
        let line = format!(
            "[{:02}:{:02}:{:02}] Lee ({lang}): {fact}",
            end / 3600,
            end / 60 % 60,
            end % 60
        );
        if i >= 3 {
            transcript.push_str(&line);
        }
        gold.push(if i < 3 { fact.to_owned() } else { line });
        meetings.push(Meeting {
            minutes: Some((end / 60 + 2) as u64),
            ..meeting(start, &format!("Weekly review {i}"), context, transcript)
        });
    }
    (meetings, gold)
}

fn frozen_hits(materialize: bool) -> Vec<bool> {
    let tmp = tempfile::tempdir().unwrap();
    let (meetings, gold) = corpus();
    let context = context_of(&meetings);
    assert_eq!(context.included, CASES.len());
    let mut hits = Vec::new();
    let mut chars = Vec::new();
    let mut max_bytes = 0;
    for (i, &(question, _)) in CASES.iter().enumerate() {
        let full = prompt_for(tmp.path(), &context, question, materialize);
        let hit = reached(&full, &meetings[i].id, &gold[i]);
        hits.push(hit);
        chars.push(full.chars().count());
        max_bytes = max_bytes.max(full.len());
        println!(
            "materialize={materialize} case={i} hit={hit} chars={} bytes={}",
            chars[i],
            full.len()
        );
    }
    chars.sort_unstable();
    println!(
        "materialize={materialize} hits={}/18 median_chars={} max_chars={} max_bytes={max_bytes}",
        hits.iter().filter(|hit| **hit).count(),
        (chars[8] + chars[9]) / 2,
        chars[17]
    );
    hits
}

#[test]
fn ask_evidence_frozen() {
    for materialize in [false, true] {
        frozen_hits(materialize);
    }
}

/// Printed only. These cases were fixed before the selector was written and must not be used
/// to tune it.
#[test]
fn ask_evidence_frozen_held_out() {
    let tmp = tempfile::tempdir().unwrap();
    let on = |day, hour| {
        Local
            .with_ymd_and_hms(2026, 12, day, hour, 0, 0)
            .single()
            .unwrap()
    };
    let newer = "[00:04:10] Nia (English): The Juniper launch budget is four lakh.";
    let older = "[00:06:20] Nia (English): The Juniper launch budget is two lakh.";
    let left = "[00:03:00] Omar (English): The Cobalt door opens left.";
    let right = "[00:02:00] Omar (English): Correction, the Cobalt door opens right.";
    let monday = "[00:09:00] Tess (English): Linden now ships Monday, not Friday.";
    let form = "[00:01:00] Omar (English): Omar approved the travel form.";
    let meetings = [
        (on(10, 15), "Discussed launch money.", vec![newer]),
        (on(9, 15), "Discussed the door.", vec![right]),
        (on(8, 15), "Discussed the door.", vec![form, left]),
        (on(4, 15), "Linden ships Friday.", vec![monday]),
        (on(3, 15), "Discussed launch money.", vec![older]),
    ]
    .map(|(start, context, lines)| meeting(start, "Weekly review", context, lines.join("\n")));
    let context = context_of(&meetings);
    let all = [newer, older, left, right, monday, form];
    let cases = [
        (
            "one week by date",
            "What was the Juniper launch budget on 2026-12-03?",
            vec![older],
        ),
        (
            "both weeks",
            "What did we say about the Juniper launch budget?",
            vec![older, newer],
        ),
        ("no answer", "Who approved the Walnut tender?", vec![]),
        (
            "contradicting calls",
            "Does the Cobalt door open left or right?",
            vec![left, right],
        ),
        (
            "contradicting summary",
            "When does Linden ship?",
            vec![monday],
        ),
    ];
    for materialize in [false, true] {
        for (name, question, gold) in &cases {
            let full = prompt_for(tmp.path(), &context, question, materialize);
            let count = |lines: &[&str]| lines.iter().filter(|line| full.contains(**line)).count();
            println!(
                "held_out materialize={materialize} case={name:?} gold={}/{} transcript_lines={}",
                count(gold),
                gold.len(),
                count(&all)
            );
        }
    }
}
