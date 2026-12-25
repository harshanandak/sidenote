//! Subtitle exports from meeting-relative whole seconds.
use super::{Meeting, Path, PathBuf, file_name, fs, io};
use crate::core::Line;

#[derive(Clone, Copy)]
pub enum Format {
    Srt,
    Vtt,
}

pub fn available(m: &Meeting, original: bool) -> bool {
    if original && let Some(routed) = &m.routed {
        return routed.segments.iter().any(|s| {
            (s.end > s.start || s.sources.len() == 1) && !s.text_original.trim().is_empty()
        });
    }
    m.lines
        .iter()
        .any(|l| l.seconds.is_some() && !l.text.trim().is_empty())
}

fn timestamp(ms: u128, separator: char) -> String {
    format!(
        "{:02}:{:02}:{:02}{separator}{:03}",
        ms / 3600000,
        ms / 60000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

fn caption(line: &Line, format: Format) -> String {
    let mut text = String::new();
    if !line.who.trim().is_empty() {
        text.push_str(line.who.trim());
        text.push_str(": ");
    }
    text.push_str(&line.text);
    let mut out = String::new();
    let mut width = 0;
    for word in text.split_whitespace() {
        let len = word.chars().count();
        if width > 0 {
            if width + len > 42 {
                out.push('\n');
                width = 0;
            } else {
                out.push(' ');
                width += 1;
            }
        }
        out.push_str(word);
        width += len;
    }
    match format {
        Format::Srt => out.replace("-->", "→"),
        Format::Vtt => out
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;"),
    }
}

fn render(lines: &[Line], format: Format) -> Option<(String, usize)> {
    let mut skipped = 0;
    let mut cues = Vec::new();
    for line in lines {
        let Some(second) = line.seconds else {
            skipped += 1;
            continue;
        };
        if !line.text.trim().is_empty() {
            cues.push((second, line));
        }
    }
    if cues.is_empty() {
        return None;
    }
    cues.sort_by_key(|cue| cue.0);
    let (mut out, separator) = match format {
        Format::Srt => (String::new(), ','),
        Format::Vtt => (String::from("WEBVTT\n\n"), '.'),
    };
    let mut first = 0;
    let mut earliest = 0;
    while first < cues.len() {
        let second = cues[first].0;
        let count = cues[first..]
            .iter()
            .take_while(|cue| cue.0 == second)
            .count();
        let base = u128::from(second) * 1000;
        for offset in 0..count {
            let index = first + offset;
            let start = earliest.max(base + offset as u128 * 1000 / count as u128);
            let next = if offset + 1 < count {
                base + (offset + 1) as u128 * 1000 / count as u128
            } else {
                cues.get(index + 1)
                    .map_or(start + 4000, |cue| u128::from(cue.0) * 1000)
            };
            let end = next.clamp(start + 1, start + 7000);
            earliest = end;
            if matches!(format, Format::Srt) {
                out.push_str(&format!("{}\n", index + 1));
            }
            out.push_str(&format!(
                "{} --> {}\n{}\n\n",
                timestamp(start, separator),
                timestamp(end, separator),
                caption(cues[index].1, format)
            ));
        }
        first += count;
    }
    Some((out, skipped))
}

/// Returns the saved path and number of untimed lines omitted, or None when no file was written.
pub fn write(
    root: &Path,
    meeting: &Meeting,
    format: Format,
) -> io::Result<Option<(PathBuf, usize)>> {
    let Some((body, skipped)) = render(&meeting.lines, format) else {
        return Ok(None);
    };
    let dir = root.join("exports");
    fs::create_dir_all(&dir)?;
    let extension = match format {
        Format::Srt => "srt",
        Format::Vtt => "vtt",
    };
    let path = dir.join(file_name(meeting)).with_extension(extension);
    fs::write(&path, body)?;
    Ok(Some((path, skipped)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(seconds: Option<u64>, text: &str) -> Line {
        Line {
            seconds,
            who: "Jo".into(),
            at: String::new(),
            language: String::new(),
            text: text.into(),
        }
    }

    #[test]
    fn ordered_cues_and_safe_payloads() {
        let lines = [
            line(Some(3661), "A -->\n\n & <B>"),
            line(None, "missing"),
            line(Some(3661), ""),
            line(Some(3661), "  "),
            line(Some(3661), "end"),
        ];
        let (srt, skipped) = render(&lines, Format::Srt).unwrap();
        assert_eq!(skipped, 1);
        assert_eq!(
            srt,
            "1\n01:01:01,000 --> 01:01:01,500\nJo: A → & <B>\n\n2\n01:01:01,500 --> 01:01:05,500\nJo: end\n\n"
        );
        assert_eq!(
            render(&lines, Format::Vtt).unwrap().0,
            "WEBVTT\n\n01:01:01.000 --> 01:01:01.500\nJo: A --&gt; &amp; &lt;B&gt;\n\n01:01:01.500 --> 01:01:05.500\nJo: end\n\n"
        );
    }

    #[test]
    fn out_of_order_cues_preserve_ties() {
        let lines = [
            line(Some(5), "first"),
            line(Some(2), "earlier"),
            line(Some(5), "second"),
        ];
        assert_eq!(
            render(&lines, Format::Vtt).unwrap().0,
            "WEBVTT\n\n00:00:02.000 --> 00:00:05.000\nJo: earlier\n\n00:00:05.000 --> 00:00:05.500\nJo: first\n\n00:00:05.500 --> 00:00:09.500\nJo: second\n\n"
        );
    }

    #[test]
    fn long_gap_and_unicode_word_boundary() {
        let word = "界".repeat(38);
        let lines = [
            line(Some(0), &format!("{word} café")),
            line(Some(360000), "done"),
        ];
        assert_eq!(
            render(&lines, Format::Srt).unwrap().0,
            format!(
                "1\n00:00:00,000 --> 00:00:07,000\nJo: {word}\ncafé\n\n2\n100:00:00,000 --> 100:00:04,000\nJo: done\n\n"
            )
        );
    }
}
