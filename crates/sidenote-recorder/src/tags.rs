//! Ported from Hex `src/meeting/tags.rs` (@09cec5f51, MIT; see `THIRD_PARTY_NOTICES.md` at the repository root).
//! The user's own labels on a recording, kept in its manifest
//! ([`crate::folder::MeetingManifest::tags`]) and in the exported
//! Markdown's YAML frontmatter as `tags:`.
//!
//! Adapted: Hex gates the frontmatter on its Labs › Meeting tags toggle and
//! rewrites an owned export through its MeetingWrite machinery; Sidenote's
//! recorder has neither, so tags are always kept in the export and this
//! module carries only normalization and frontmatter shaping. Tag editing
//! UI and filtering are not ported.

/// At most this many tags on one recording.
pub const MAX_TAGS: usize = 20;
/// A tag longer than this many characters is cut.
const MAX_TAG_CHARS: usize = 64;

/// One tag as Hex keeps it: whitespace collapsed to single spaces, control
/// characters dropped, and at most [`MAX_TAG_CHARS`] characters. `None` when
/// nothing is left.
pub fn normalize_tag(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let tag = cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_TAG_CHARS)
        .collect::<String>()
        .trim_end()
        .to_string();
    (!tag.is_empty()).then_some(tag)
}

/// Normalized tags in their order, each once regardless of case (the first
/// spelling wins), at most [`MAX_TAGS`].
pub fn normalize<S: AsRef<str>>(tags: impl IntoIterator<Item = S>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for tag in tags
        .into_iter()
        .filter_map(|tag| normalize_tag(tag.as_ref()))
    {
        if kept.len() == MAX_TAGS {
            break;
        }
        if !kept.iter().any(|seen| same_tag(seen, &tag)) {
            kept.push(tag);
        }
    }
    kept
}

/// Whether two tags are the same label, ignoring case.
pub fn same_tag(left: &str, right: &str) -> bool {
    left.to_lowercase() == right.to_lowercase()
}

/// `tags:` as a YAML block list, each tag double-quoted.
fn tags_block(tags: &[String]) -> String {
    let mut block = String::from("tags:\n");
    for tag in tags {
        let quoted = tag.replace('\\', "\\\\").replace('"', "\\\"");
        block.push_str(&format!("  - \"{quoted}\"\n"));
    }
    block
}

/// `markdown` with its frontmatter's `tags:` set to `tags`. Other
/// frontmatter keys stay as they are. A document without frontmatter gains
/// one only when there are tags, and one whose frontmatter held only tags
/// loses it once none are left.
pub fn apply_frontmatter(markdown: &str, tags: &[String]) -> String {
    let lines: Vec<&str> = markdown.split_inclusive('\n').collect();
    let is_fence = |line: &str| line.trim_end() == "---";
    let close = lines
        .first()
        .filter(|line| is_fence(line))
        .and_then(|_| lines.iter().skip(1).position(|line| is_fence(line)))
        .map(|offset| offset + 1);
    let Some(close) = close else {
        if tags.is_empty() {
            return markdown.to_string();
        }
        return format!("---\n{}---\n\n{markdown}", tags_block(tags));
    };
    let mut kept = String::new();
    let mut placed = false;
    let mut in_tags = false;
    for line in &lines[1..close] {
        let continues = line.starts_with([' ', '\t', '-']) || line.trim().is_empty();
        if in_tags && continues {
            continue;
        }
        in_tags = false;
        if let Some(value) = line.strip_prefix("tags:") {
            in_tags = value.trim().is_empty();
            if !tags.is_empty() && !placed {
                kept.push_str(&tags_block(tags));
                placed = true;
            }
            continue;
        }
        kept.push_str(line);
    }
    if !tags.is_empty() && !placed {
        if !kept.is_empty() && !kept.ends_with('\n') {
            kept.push('\n');
        }
        kept.push_str(&tags_block(tags));
    }
    let rest: String = lines[close + 1..].concat();
    if kept.trim().is_empty() {
        return rest
            .strip_prefix("\r\n")
            .or_else(|| rest.strip_prefix('\n'))
            .unwrap_or(&rest)
            .to_string();
    }
    format!("{}{kept}{}{rest}", lines[0], lines[close])
}

/// A Markdown export carrying `tags` in its frontmatter; unchanged while a
/// meeting has none.
pub fn with_frontmatter(markdown: String, tags: &[String]) -> String {
    if tags.is_empty() {
        return markdown;
    }
    apply_frontmatter(&markdown, tags)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(list: &[&str]) -> Vec<String> {
        list.iter().map(|tag| tag.to_string()).collect()
    }

    #[test]
    fn tags_are_trimmed_kept_once_and_capped() {
        assert_eq!(
            normalize(["  Acme ", "acme", "Website\n redesign", "", "Kickoff"]),
            tags(&["Acme", "Website redesign", "Kickoff"])
        );
        assert_eq!(normalize((0..30).map(|n| n.to_string())).len(), MAX_TAGS);
        assert_eq!(normalize_tag(&"x".repeat(100)).unwrap().chars().count(), 64);
    }

    #[test]
    fn a_document_without_frontmatter_gains_one_only_with_tags() {
        let doc = "# Kickoff\n\n## Transcript\n";
        assert_eq!(apply_frontmatter(doc, &[]), doc);
        let tagged = apply_frontmatter(doc, &tags(&["Acme", "Say \"hi\""]));
        assert_eq!(
            tagged,
            "---\ntags:\n  - \"Acme\"\n  - \"Say \\\"hi\\\"\"\n---\n\n# Kickoff\n\n## Transcript\n"
        );
        assert_eq!(apply_frontmatter(&tagged, &[]), doc);
    }

    #[test]
    fn other_frontmatter_keys_are_kept() {
        let doc = "---\nauthor: me\ntags:\n  - old\n  - older\nstatus: done\n---\n# Call\n";
        assert_eq!(
            apply_frontmatter(doc, &tags(&["Acme"])),
            "---\nauthor: me\ntags:\n  - \"Acme\"\nstatus: done\n---\n# Call\n"
        );
        assert_eq!(
            apply_frontmatter(doc, &[]),
            "---\nauthor: me\nstatus: done\n---\n# Call\n"
        );
        let inline = "---\ntags: [a, b]\n---\n# Call\n";
        assert_eq!(
            apply_frontmatter(inline, &tags(&["c"])),
            "---\ntags:\n  - \"c\"\n---\n# Call\n"
        );
        let untagged = "---\nauthor: me\n---\n# Call\n";
        assert_eq!(
            apply_frontmatter(untagged, &tags(&["c"])),
            "---\nauthor: me\ntags:\n  - \"c\"\n---\n# Call\n"
        );
    }

    #[test]
    fn with_frontmatter_leaves_an_untagged_export_alone() {
        let doc = "# Kickoff\n".to_string();
        assert_eq!(with_frontmatter(doc.clone(), &[]), doc);
        assert!(with_frontmatter(doc, &tags(&["Acme"])).starts_with("---\ntags:\n"));
    }
}
