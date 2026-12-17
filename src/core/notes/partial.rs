//! Summary text read from an answer that is still being written.
//! It is kept beside the job, never in the meeting folder, so nothing that reads
//! saved notes can find it. `read` serves it only while the run that wrote it is alive.
use super::{
    attempt::{self, Identity},
    queue,
};
use crate::core::{file_reads, store_io};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const INTERVAL: Duration = Duration::from_millis(500);

/// Only the reading part of the notes. Tasks stay out until the answer is checked.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Text {
    pub title: String,
    pub context: Vec<String>,
    pub topics: Vec<Topic>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Topic {
    pub title: String,
    pub points: Vec<Point>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Point {
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    attempt: Identity,
    text: Text,
}

fn folder(root: &Path) -> PathBuf {
    root.join("local/notes-partial")
}
pub(super) fn path(root: &Path, id: &str) -> PathBuf {
    folder(root).join(format!("{id}.json"))
}

pub fn read(root: &Path, id: &str) -> io::Result<Option<Text>> {
    if !queue::valid_id(id) {
        return Err(store_io::invalid("Invalid meeting id"));
    }
    let saved: Saved = match store_io::read_bounded(&path(root, id), file_reads::JOURNAL_MAX) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let live = attempt::active(root, id)?.as_ref() == Some(&saved.attempt)
        && !saved.attempt.cancelled(root)?;
    Ok(live.then_some(saved.text))
}

/// Removes what a crashed worker left. The caller holds the worker lock, so no run is writing.
pub(super) fn sweep(root: &Path) -> io::Result<()> {
    let folder = folder(root);
    if !folder.try_exists()? {
        return Ok(());
    }
    store_io::reject_reparse(&folder)?;
    for entry in fs::read_dir(&folder)? {
        let _ = fs::remove_file(entry?.path());
    }
    Ok(())
}

/// Removes what a crashed run left for a meeting that is being deleted. It is never moved with the
/// meeting: the next worker may sweep it at any moment, and a delete cannot finish without a file
/// it recorded. A failure is ignored because that sweep removes the file too.
pub(in crate::core) fn discard(root: &Path, id: &str) {
    if store_io::reject_reparse(&folder(root)).is_ok() {
        let _ = store_io::retry_sharing_violation(|| fs::remove_file(path(root, id)));
    }
}

/// Publishes one run's unfinished text and removes it when dropped.
/// Errors are ignored: losing the preview must never fail the notes.
pub(super) struct Partial {
    root: PathBuf,
    path: PathBuf,
    attempt: Identity,
    shown: RefCell<(Option<Instant>, Text)>,
}
impl Partial {
    pub fn new(root: &Path, id: &str, attempt: Identity) -> Self {
        Self {
            root: root.to_owned(),
            path: path(root, id),
            attempt,
            shown: RefCell::default(),
        }
    }
    /// `answer` is everything received so far. Writes only when another line has finished,
    /// and waits an interval after each look, so a slow disk is not written back to back.
    pub fn show(&self, answer: &str) {
        self.show_by(answer, Instant::now);
    }
    pub fn show_by(&self, answer: &str, clock: impl Fn() -> Instant) {
        let mut shown = self.shown.borrow_mut();
        if shown.0.is_some_and(|due| clock() < due) {
            return;
        }
        self.publish(answer, &mut shown.1);
        shown.0 = Some(clock() + INTERVAL);
    }
    fn publish(&self, answer: &str, shown: &mut Text) {
        let Some(text) = extract(answer).filter(|text| text != shown) else {
            return;
        };
        if self.attempt.cancelled(&self.root).unwrap_or(true) {
            return;
        }
        let saved = Saved {
            attempt: self.attempt.clone(),
            text,
        };
        if serde_json::to_vec(&saved)
            .is_ok_and(|bytes| store_io::atomic_write(&self.path, &bytes).is_ok())
        {
            *shown = saved.text;
        }
    }
    pub fn clear(&self) {
        *self.shown.borrow_mut() = Default::default();
        let _ = store_io::retry_sharing_violation(|| fs::remove_file(&self.path));
    }
}
impl Drop for Partial {
    fn drop(&mut self) {
        self.clear();
    }
}

fn extract(answer: &str) -> Option<Text> {
    let mut text: Text = serde_json::from_str(&finished(answer)?).ok()?;
    text.context.retain(|line| !line.trim().is_empty());
    text.topics.retain(|topic| !topic.title.trim().is_empty());
    for topic in &mut text.topics {
        topic.points.retain(|point| !point.text.trim().is_empty());
    }
    (text != Text::default()).then_some(text)
}

/// The JSON object in `answer`, cut after its last finished value and closed there.
/// A key without its value is not finished.
fn finished(answer: &str) -> Option<String> {
    let json = &answer[answer.find('{')?..];
    let mut open = Vec::new();
    let mut end = 0;
    let mut key = false;
    let mut bytes = json.bytes().enumerate();
    while let Some((at, byte)) = bytes.next() {
        match byte {
            b'{' | b'[' => {
                open.push(if byte == b'{' { '}' } else { ']' });
                key = byte == b'{';
                end = at + 1;
            }
            b'}' | b']' => {
                if open.pop() != Some(char::from(byte)) {
                    return None;
                }
                end = at + 1;
                if open.is_empty() {
                    break;
                }
            }
            b'"' => loop {
                match bytes.next() {
                    Some((_, b'\\')) => {
                        bytes.next();
                    }
                    Some((at, b'"')) => {
                        if !key {
                            end = at + 1;
                        }
                        break;
                    }
                    Some(_) => {}
                    None => break,
                }
            },
            b':' => key = false,
            b',' => {
                end = at;
                key = open.last() == Some(&'}');
            }
            _ => {}
        }
    }
    let mut out = json[..end].to_owned();
    out.extend(open.iter().rev());
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"Here: {"title":"Plan \"the\" launch","kind":"call","people":["Mira"],"context":["Kit é is late."],"topics":[{"title":"Lamp","points":[{"type":"decided","text":"Use {three} [samples], not two.","who":null,"at":["00:00:01"]},{"type":"fact","text":"Cost is 4.","who":"Oskar"}]},{"title":"Video","points":[]}],"todo":[{"title":"Print samples"}],"to_settle":[]} done"#;

    fn lines(text: &Text) -> Vec<String> {
        let mut lines = vec![text.title.clone()];
        lines.extend(text.context.clone());
        for topic in &text.topics {
            lines.push(topic.title.clone());
            lines.extend(topic.points.iter().map(|point| point.text.clone()));
        }
        lines.retain(|line| !line.is_empty());
        lines
    }

    #[test]
    fn every_cut_of_an_answer_gives_only_finished_lines() {
        let whole = extract(ANSWER).unwrap();
        assert_eq!(whole.topics[0].points[0].kind, "decided");
        let all = lines(&whole);
        assert_eq!(
            all,
            [
                "Plan \"the\" launch",
                "Kit é is late.",
                "Lamp",
                "Use {three} [samples], not two.",
                "Cost is 4.",
                "Video"
            ]
        );
        let mut seen = 0;
        for end in (0..=ANSWER.len()).filter(|end| ANSWER.is_char_boundary(*end)) {
            let now = extract(&ANSWER[..end]).map_or(Vec::new(), |text| lines(&text));
            assert!(all.starts_with(&now), "cut at {end}: {now:?}");
            assert!(now.len() >= seen, "cut at {end} lost a line");
            seen = now.len();
        }
        assert_eq!(seen, all.len());
    }

    #[test]
    fn a_heading_shows_before_its_first_point() {
        let text = extract(r#"{"title":"Plan","topics":[{"title":"Lamp","points":[{"type":"fa"#);
        assert_eq!(text.unwrap().topics[0].title, "Lamp");
    }

    #[test]
    fn answers_that_are_not_notes_show_nothing() {
        for answer in [
            "",
            "Sorry, no.",
            "{",
            "{]",
            r#"{"title":3,"#,
            r#"{"other":"x"}"#,
        ] {
            assert_eq!(extract(answer), None, "{answer}");
        }
    }
}
