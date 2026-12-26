//! Read-only Zone-3 signal extractors implementing [`ParticipantSignalSource`].
use super::{
    DecisionKind as D, ParticipantSignal, ParticipantSignalSource, SignalContext, SignalKind as K,
    denylists,
};
use crate::core::{Meeting, file_reads, live, meetings, speaker_labels, speakers};
use serde_json::Value;
use std::path::Path;

const REPORTED_OR_NEGATED: &str = "he said|she said|they said|for example|e.g.|pretend|suppose|i'm not |i am not |not my name|no soy |je ne suis pas |ich bin nicht ";
const CONDITIONAL_OR_HYPOTHETICAL: &str = concat!(
    "if i'm |if i’m |if i am |if my name is |",
    "suppose i'm |suppose i’m |suppose i am |suppose my name is |",
    "imagine i'm |imagine i’m |imagine i am |imagine my name is |",
    "pretend i'm |pretend i’m |pretend i am |pretend my name is |",
    "si soy |si me llamo |supongamos que soy |supongamos que me llamo |",
    "imagina que soy |imagina que me llamo |imaginemos que soy |imaginemos que me llamo |",
    "finge que soy |finge que me llamo |finjamos que soy |finjamos que me llamo |",
    "si je suis |si je m'appelle |si je m’appelle |",
    "supposons que je suis |supposons que je sois |supposons que je m'appelle |supposons que je m’appelle |",
    "imagine que je suis |imagine que je m'appelle |imagine que je m’appelle |imaginons que je suis |imaginons que je sois |",
    "fais comme si j'étais |fais comme si j’étais |faisons comme si j'étais |faisons comme si j’étais |",
    "wenn ich |angenommen, ich |angenommen ich |stell dir vor, ich |stell dir vor ich |tu so, als wäre ich |tu so als wäre ich |",
    "अगर मैं |अगर मेरा नाम |मान लो मैं |मान लो कि मैं |मान लीजिए मैं |मान लीजिए कि मैं |",
    "कल्पना करो कि मैं |कल्पना कीजिए कि मैं |नाटक करो कि मैं |नाटक कीजिए कि मैं "
);
const MENTION_CUES: &str = "send it to |send to |ask |tell |check with ";
const SELF_INTRO_CUES: &str = "hi, i'm |hello, i'm |hey, i'm |my name is |i'm |i am |this is |hola, soy |me llamo |soy |bonjour, je suis |je m'appelle |je suis |hallo, ich bin |mein name ist |ich bin |मेरा नाम |मैं ";
const STOP_WORDS: &str = "a an and at back calling de fine from good here in joining not of on ready sorry the to von with working है हूँ हूं बोल";

/// Returns the default slice-2b signal sources (strictly read-only, zero cloud polling).
pub fn default_sources() -> Vec<Box<dyn ParticipantSignalSource>> {
    vec![
        Box::new(HexManifestSignalSource),
        Box::new(CalendarAndImportSource),
        Box::new(TranscriptCueScanner),
        Box::new(SummaryAndTaskSource),
        Box::new(MarkdownRosterSource),
        Box::new(TrackHintSource),
    ]
}

fn sig(src: &str, d: D, k: K, ev: impl Into<String>) -> ParticipantSignal {
    ParticipantSignal {
        source_id: src.into(),
        decision: d,
        kind: k,
        target_speaker: None,
        target_second: None,
        candidate_name: None,
        candidate_email: None,
        candidate_person_id: None,
        candidate_org: None,
        evidence: ev.into(),
    }
}
fn push_org(out: &mut Vec<ParticipantSignal>, src: &str, email: &str, ctx: &SignalContext<'_>) {
    if let Some(dom) = denylists::org_domain(email)
        && let Some(org) = ctx.org_domains.get(&dom)
        && let Some(email) = denylists::canonical_email(email)
    {
        let mut s = sig(
            src,
            D::Affiliation,
            K::EmailDomainOrg,
            format!("domain:{dom}"),
        );
        s.candidate_email = Some(email);
        s.candidate_org = Some(org.clone());
        out.push(s);
    }
}
/// A cleaned name that can be a person, which a number label such as "Speaker 1" cannot.
fn person_name(raw: &str) -> Option<String> {
    speakers::clean_name(raw).filter(|name| !speakers::is_number_label(name))
}
fn name_kind(name: &str, full: K) -> K {
    if name.split_whitespace().count() >= 2 {
        full
    } else {
        K::TranscriptSelfIntroFirst
    }
}

/// Reads `manifest.json` `speakers[]` (`call_app | calendar | user`) plus explicit user bindings.
pub struct HexManifestSignalSource;
impl ParticipantSignalSource for HexManifestSignalSource {
    fn source_id(&self) -> &'static str {
        "hex_manifest"
    }
    fn extract(&self, meeting: &Meeting, ctx: &SignalContext<'_>) -> Vec<ParticipantSignal> {
        let (mut out, src) = (Vec::new(), self.source_id());
        for (id, pid) in speaker_labels::bound_speakers(&meeting.folder) {
            let ev = format!("speaker_labels:{id}");
            let mut s = sig(src, D::SpeakerTurn, K::ExplicitSpeakerBinding, ev);
            (s.target_speaker, s.candidate_person_id) = (Some(id), Some(pid));
            out.push(s);
        }
        let Ok(manifest) = speakers::manifest(&meeting.folder) else {
            return out;
        };
        for row in manifest["speakers"].as_array().into_iter().flatten() {
            let Some(id) = row["id"].as_str().filter(|s| speakers::hex_id(s)) else {
                continue;
            };
            if !matches!(row["from"].as_str(), Some("call_app" | "calendar" | "user")) {
                continue;
            }
            let raw_email = row["email"].as_str();
            if raw_email.is_some_and(denylists::is_shared_or_role_mailbox) {
                continue;
            }
            let name = row["name"].as_str().and_then(person_name);
            if let Some(email) = raw_email {
                let Some(norm) = denylists::canonical_email(email) else {
                    continue;
                };
                for dec in [D::SpeakerTurn, D::Attendance] {
                    let ev = if row["from"] == "user" {
                        format!("user_email:{id}")
                    } else {
                        format!("manifest_email:{id}")
                    };
                    let mut s = sig(src, dec, K::TrustedSpeakerEmail, ev);
                    s.target_speaker = (dec == D::SpeakerTurn).then(|| id.into());
                    (s.candidate_email, s.candidate_name) = (Some(norm.clone()), name.clone());
                    out.push(s);
                }
                push_org(&mut out, src, email, ctx);
            } else if let Some(name) = name {
                let k = name_kind(&name, K::UniqueManifestFullName);
                for dec in [D::SpeakerTurn, D::Attendance] {
                    let mut s = sig(src, dec, k, format!("manifest_speaker:{id}"));
                    s.target_speaker = (dec == D::SpeakerTurn).then(|| id.into());
                    s.candidate_name = Some(name.clone());
                    out.push(s);
                }
            }
        }
        out
    }
}

/// Reads local `manifest.json` attendee/import metadata (zero cloud polling).
pub struct CalendarAndImportSource;
impl ParticipantSignalSource for CalendarAndImportSource {
    fn source_id(&self) -> &'static str {
        "calendar_import"
    }
    fn extract(&self, meeting: &Meeting, ctx: &SignalContext<'_>) -> Vec<ParticipantSignal> {
        let (mut out, src) = (Vec::new(), self.source_id());
        let Ok(m) = speakers::manifest(&meeting.folder) else {
            return out;
        };
        let cal = m.get("calendar").and_then(|c| c.get("attendees"));
        let lists = [m.get("attendees"), m.get("participants"), cal];
        for row in lists
            .into_iter()
            .flatten()
            .filter_map(Value::as_array)
            .flatten()
        {
            let (name, email) = match row {
                Value::String(s) if denylists::split_email(s).is_some() => (None, Some(s.as_str())),
                Value::String(s) => (Some(s.as_str()), None),
                Value::Object(_) => (row["name"].as_str(), row["email"].as_str()),
                _ => (None, None),
            };
            if email.is_some_and(denylists::is_shared_or_role_mailbox) {
                continue;
            }
            let clean = name.and_then(person_name);
            if let Some(email) = email {
                let mut s = sig(src, D::Attendance, K::TrustedSpeakerEmail, "calendar_email");
                s.candidate_email = denylists::canonical_email(email);
                s.candidate_name = clean;
                out.push(s);
                push_org(&mut out, src, email, ctx);
            } else if let Some(name) = clean.filter(|n| n.split_whitespace().count() >= 2) {
                let mut s = sig(
                    src,
                    D::Attendance,
                    K::UniqueManifestFullName,
                    "calendar_name",
                );
                s.candidate_name = Some(name);
                out.push(s);
            }
        }
        out
    }
}

/// Pure Rust deterministic transcript scanner excluding quotes, negation, and third-person mentions.
pub struct TranscriptCueScanner;
impl ParticipantSignalSource for TranscriptCueScanner {
    fn source_id(&self) -> &'static str {
        "transcript_cue"
    }
    fn extract(&self, meeting: &Meeting, _ctx: &SignalContext<'_>) -> Vec<ParticipantSignal> {
        let (mut out, src) = (Vec::new(), self.source_id());
        let raw_sp = read_raw_speakers(&meeting.folder);
        for (idx, line) in meeting.lines.iter().enumerate() {
            let sp = raw_sp
                .get(idx)
                .filter(|(s, _)| line.seconds == Some(*s))
                .map_or(line.who.as_str(), |(_, s)| s.as_str());
            let clean = strip_quoted(&line.text);
            extract_mentions(&mut out, src, line.seconds, &clean);
            let lower = clean.to_lowercase();
            if REPORTED_OR_NEGATED.split('|').any(|f| lower.contains(f)) {
                continue;
            }
            if let Some(name) = extract_self_intro(&clean) {
                if speaker_labels::is_ambiguous_raw_speaker(meeting, sp) {
                    continue;
                }
                let k = name_kind(&name, K::TranscriptSelfIntroFull);
                let mut s = sig(src, D::SpeakerTurn, k, "self_intro");
                s.target_speaker = Some(sp.to_owned());
                (s.target_second, s.candidate_name) = (line.seconds, Some(name));
                out.push(s);
            }
        }
        out
    }
}

/// Reads `summary.people`, task `owner`, and `to_settle.waits_on`.
pub struct SummaryAndTaskSource;
impl ParticipantSignalSource for SummaryAndTaskSource {
    fn source_id(&self) -> &'static str {
        "summary_task"
    }
    fn extract(&self, meeting: &Meeting, _ctx: &SignalContext<'_>) -> Vec<ParticipantSignal> {
        let (mut out, src, sum) = (Vec::new(), self.source_id(), &meeting.summary);
        for name in sum.people.iter().filter_map(|p| person_name(p)) {
            let mut s = sig(src, D::Attendance, K::SummaryParticipant, "summary_people");
            s.candidate_name = Some(name);
            out.push(s);
        }
        let todos = sum.todo.iter().filter_map(|t| t.owner.as_deref());
        let settles = sum.to_settle.iter().filter_map(|q| q.waits_on.as_deref());
        for who in todos.chain(settles).filter_map(person_name) {
            let mut s = sig(src, D::Mention, K::TranscriptMention, "task_or_settle");
            s.candidate_name = Some(who);
            out.push(s);
        }
        out
    }
}

/// Emits confirmed roster alias attendance and company affiliation candidates from `Affiliations`.
pub struct MarkdownRosterSource;
impl ParticipantSignalSource for MarkdownRosterSource {
    fn source_id(&self) -> &'static str {
        "markdown_roster"
    }
    fn extract(&self, meeting: &Meeting, ctx: &SignalContext<'_>) -> Vec<ParticipantSignal> {
        let (mut out, src) = (Vec::new(), self.source_id());
        for name in meeting.summary.people.iter().filter_map(|p| person_name(p)) {
            if !ctx.affiliations.has_roster_name(&name) {
                continue;
            }
            let mut s = sig(src, D::Attendance, K::RosterAlias, "markdown_roster");
            s.candidate_name = Some(name.clone());
            out.push(s);
            if let Some(org) = &ctx.affiliations.company {
                let matches = ctx.orgs.find_by_name(org);
                let org = if matches.len() == 1 {
                    matches[0].clone()
                } else {
                    org.clone()
                };
                let mut a = sig(src, D::Affiliation, K::RosterAlias, "roster_company");
                (a.candidate_name, a.candidate_org) = (Some(name), Some(org));
                out.push(a);
            }
        }
        out
    }
}

/// Weak hint for microphone-track lines (`You`); never forces `is_self` because guests share mics.
pub struct TrackHintSource;
impl ParticipantSignalSource for TrackHintSource {
    fn source_id(&self) -> &'static str {
        "track_hint"
    }
    fn extract(&self, meeting: &Meeting, ctx: &SignalContext<'_>) -> Vec<ParticipantSignal> {
        let owner = ctx.affiliations.your_name.trim();
        if owner.is_empty() || !meeting.lines.iter().any(|l| l.who == "You") {
            return Vec::new();
        }
        let mut s = sig(
            self.source_id(),
            D::SpeakerTurn,
            K::TrackMicHint,
            "mic_track_weak_hint",
        );
        (s.target_speaker, s.candidate_name) = (Some("You".into()), Some(owner.to_owned()));
        vec![s]
    }
}

fn read_raw_speakers(folder: &Path) -> Vec<(u64, String)> {
    let path = folder.join("english-transcript.md");
    let Ok(raw) = file_reads::text(&path, live::ROLLING_MAX_BYTES) else {
        return Vec::new();
    };
    raw.lines()
        .filter_map(|line| {
            let (stamp, after) = line.trim_start().strip_prefix('[')?.split_once("] ")?;
            let sec = meetings::seconds(stamp)?;
            let (tok, tail) = after.split_once(' ').unwrap_or((after, ""));
            let sp = if tail.starts_with('(') && !tok.ends_with(':') {
                tok
            } else {
                tok.split_once(':')?.0
            };
            (!sp.is_empty()).then(|| (sec, speakers::read_timed_label(sp)))
        })
        .collect()
}

/// Drops quoted speech; a single-quote closer followed by a letter is an apostrophe ("Priya’s").
fn strip_quoted(text: &str) -> String {
    let (mut out, mut quote, mut prev) = (String::with_capacity(text.len()), None, ' ');
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        let ends_word = !chars.peek().is_some_and(|c| c.is_alphanumeric());
        match quote {
            Some('"') if ch == '"' => quote = None,
            Some('“') if ch == '”' || ch == '“' => quote = None,
            Some('\'' | '‘') if (ch == '\'' || ch == '’') && ends_word => quote = None,
            Some(_) => {}
            None if matches!(ch, '"' | '“') => quote = Some(ch),
            None if matches!(ch, '\'' | '‘') && !prev.is_alphanumeric() => quote = Some(ch),
            None => out.push(ch),
        }
        prev = ch;
    }
    out
}

fn extract_mentions(out: &mut Vec<ParticipantSignal>, src: &str, sec: Option<u64>, text: &str) {
    for tok in text.split_whitespace() {
        if let Some((local, domain)) = denylists::split_email(tok) {
            let mut s = sig(
                src,
                D::Mention,
                K::TranscriptMention,
                "transcript_email_mention",
            );
            (s.target_second, s.candidate_email) = (sec, Some(format!("{local}@{domain}")));
            out.push(s);
        }
    }
    for cue in MENTION_CUES.split('|') {
        if let Some((_, end)) = find_cue(text, cue)
            && let Some(name) = take_name_tokens(&text[end..])
        {
            let mut s = sig(
                src,
                D::Mention,
                K::TranscriptMention,
                "transcript_name_mention",
            );
            (s.target_second, s.candidate_name) = (sec, Some(name));
            out.push(s);
        }
    }
}

fn extract_self_intro(text: &str) -> Option<String> {
    for cue in SELF_INTRO_CUES.split('|') {
        for (pos, end) in find_cues(text, cue) {
            if !text[..pos]
                .chars()
                .next_back()
                .is_some_and(char::is_alphabetic)
                && !conditional_governs_intro(text, pos, end)
                && let Some(name) = take_name_tokens(&text[end..])
            {
                return Some(name);
            }
        }
    }
    None
}

fn conditional_governs_intro(text: &str, intro_start: usize, intro_end: usize) -> bool {
    CONDITIONAL_OR_HYPOTHETICAL.split('|').any(|marker| {
        find_cues(text, marker).any(|(start, end)| {
            text[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric())
                && start < intro_end
                && intro_start < end
        })
    })
}

/// Case-insensitive first match of a lowercase `cue`, as byte offsets into the original `text`.
fn find_cue(text: &str, cue: &str) -> Option<(usize, usize)> {
    find_cues(text, cue).next()
}

fn find_cues<'a>(text: &'a str, cue: &'a str) -> impl Iterator<Item = (usize, usize)> + 'a {
    text.char_indices()
        .filter_map(|(start, _)| cue_match_at(text, start, cue).map(|end| (start, end)))
}

fn cue_match_at(text: &str, start: usize, cue: &str) -> Option<usize> {
    let (mut want, mut end) = (cue.chars(), start);
    for (i, c) in text[start..].char_indices() {
        if want.as_str().is_empty() {
            break;
        }
        for l in c.to_lowercase() {
            (want.next() == Some(l)).then_some(())?;
        }
        end = start + i + c.len_utf8();
    }
    want.as_str().is_empty().then_some(end)
}

fn take_name_tokens(tail: &str) -> Option<String> {
    let mut parts = Vec::new();
    for raw in tail.split_whitespace().take(3) {
        let tok = raw.trim_end_matches([',', '.', '!', '?', ';', ':', '।']);
        let lower = tok.to_lowercase();
        let bad = tok.is_empty()
            || tok.contains('@')
            || STOP_WORDS.split_ascii_whitespace().any(|w| w == lower)
            || !tok.chars().all(|c| {
                c.is_alphabetic()
                    || matches!(
                        c,
                        '-' | '\''
                            | '\u{0300}'..='\u{036f}'
                            | '\u{0901}'..='\u{0903}'
                            | '\u{093c}'
                            | '\u{094d}'
                    )
            });
        if bad
            || tok
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii() && !c.is_ascii_uppercase())
        {
            break;
        }
        parts.push(tok);
        if raw.len() != tok.len() {
            break;
        }
    }
    person_name(&parts.join(" "))
}
