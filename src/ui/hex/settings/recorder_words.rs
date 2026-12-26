//! Built-in recorder settings for allowed detection languages and SideNote's own word list.
use super::{
    Kit, TextArea, TextInput, card as settings_card, highlight, recorder_save_failed, save_config,
    setting_row,
};
use crate::ui::{
    State,
    kit::tokens::{self, Space},
    models::LANGUAGES,
    roles,
    theme::Palette,
    widgets::{ButtonRole, button, pressable, row_action},
};
use rune::{El, TextEdit, col, row};
use sidenote::core::config::{MAX_ALLOWED_LANGUAGES, MAX_VOCABULARY_CHARS, MAX_VOCABULARY_ENTRIES};
use sidenote_recorder::languages::{language_name, named};

const INPUT_MIN_W: f32 = 140.0;
const EDIT_MIN_W: f32 = 120.0;
const COMPACT_INPUT_H: f32 = 34.0;
const FRAME_W: f32 = 1.0;
const CORNER_FIELD: f32 = 8.0;
const CORNER_ACTION: f32 = 6.0;
const SHOWN_REFUSALS: usize = 3;
const SHOWN_WORD_CHARS: usize = 40;

pub(super) const ALLOWED_LANGUAGES_TITLE: &str = "Only my languages";
pub(super) const WORDS_TITLE: &str = "Words to recognise";
const WORD_GONE: &str =
    "That word is no longer in the list. Cancel, then add it again if you still want it.";

#[derive(Default)]
pub(super) struct RecorderWordsUi {
    pub(super) allowed_open: bool,
    pub(super) language_query: TextEdit,
    pub(super) words_open: bool,
    pub(super) new_word: TextEdit,
    /// The word being changed, as it was when editing began.
    pub(super) editing: Option<String>,
    pub(super) edit_draft: TextEdit,
    pub(super) word_error: Option<String>,
    pub(super) language_error: Option<String>,
}

fn word_break(ch: char) -> bool {
    ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}')
}

fn single_word(raw: &str) -> String {
    raw.replace("\r\n", "\n").replace(word_break, " ")
}

/// Cleans and validates one word-list entry against the same rules as `Config::vocabulary`.
fn validate_word(
    raw: &str,
    existing: &[String],
    skip_index: Option<usize>,
) -> Result<String, String> {
    if skip_index.is_none() && existing.len() >= MAX_VOCABULARY_ENTRIES {
        return Err(format!(
            "Limit reached ({MAX_VOCABULARY_ENTRIES} words). Remove a word to add another."
        ));
    }
    let cleaned = single_word(raw);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return Err("Enter a word or phrase.".into());
    }
    if trimmed.chars().count() > MAX_VOCABULARY_CHARS {
        return Err(format!(
            "Words must be {MAX_VOCABULARY_CHARS} characters or fewer."
        ));
    }
    let lower = trimmed.to_lowercase();
    let duplicate = existing
        .iter()
        .enumerate()
        .any(|(i, term)| skip_index != Some(i) && term.to_lowercase() == lower);
    if duplicate {
        return Err("That word is already in the list.".into());
    }
    Ok(trimmed.to_owned())
}

fn allowed_summary(codes: &[String]) -> String {
    if codes.len() > 2 {
        format!("{} languages", codes.len())
    } else {
        allowed_names(codes)
    }
}

fn allowed_names(codes: &[String]) -> String {
    if codes.is_empty() {
        return "Any language".into();
    }
    codes
        .iter()
        .map(|code| language_name(code))
        .collect::<Vec<_>>()
        .join(", ")
}

fn words_summary(words: &[String]) -> String {
    match words.len() {
        0 => "None".into(),
        1 => "1 word".into(),
        n if n >= MAX_VOCABULARY_ENTRIES => {
            format!("{n} of {MAX_VOCABULARY_ENTRIES} (limit reached)")
        }
        n => format!("{n} words"),
    }
}

fn language_limit() -> String {
    format!("Limit reached ({MAX_ALLOWED_LANGUAGES} languages). Uncheck one to add another.")
}

fn toggle_allowed_language(s: &mut State, code: &str) {
    let currently_selected = s.config.allowed_languages.iter().any(|c| c == code);
    if !currently_selected && s.config.allowed_languages.len() >= MAX_ALLOWED_LANGUAGES {
        s.hex.shell.recorder_words.language_error = Some(language_limit());
        return;
    }
    let target = code.to_owned();
    let saved = save_config(s, |config| {
        if currently_selected {
            config.allowed_languages.retain(|c| c != &target);
        } else if !config.allowed_languages.iter().any(|c| c == &target)
            && config.allowed_languages.len() < MAX_ALLOWED_LANGUAGES
        {
            config.allowed_languages.push(target);
        }
    });
    if !saved {
        recorder_save_failed(s);
        return;
    }
    let refused = !currently_selected && !s.config.allowed_languages.iter().any(|c| c == code);
    s.hex.shell.recorder_words.language_error = refused.then(language_limit);
}

/// The start of a refused word, so a pasted paragraph can't fill the page.
fn shortened(word: &str) -> String {
    let mut shown: String = word.chars().take(SHOWN_WORD_CHARS).collect();
    if shown.len() < word.len() {
        shown.push('\u{2026}');
    }
    shown
}

/// Names the first refused words and counts the others; all of them stay in the box.
fn refusals(mut errors: Vec<String>) -> Option<String> {
    let more = errors.len().saturating_sub(SHOWN_REFUSALS);
    errors.truncate(SHOWN_REFUSALS);
    match more {
        0 => {}
        1 => errors.push("1 more was not added either.".into()),
        n => errors.push(format!("{n} more were not added either.")),
    }
    (!errors.is_empty()).then(|| errors.join("\n"))
}

fn add_word(s: &mut State) {
    let raw = s.hex.shell.recorder_words.new_word.text.clone();
    let words: Vec<_> = raw
        .split(word_break)
        .map(str::trim)
        .filter(|word| !word.is_empty())
        .collect();
    if words.is_empty() {
        s.hex.shell.recorder_words.word_error = Some("Enter a word or phrase.".into());
        return;
    }
    let mut refused = Vec::new();
    let mut errors = Vec::new();
    let saved = save_config(s, |config| {
        for &raw_word in &words {
            match validate_word(raw_word, &config.vocabulary, None) {
                Ok(word) => config.vocabulary.push(word),
                Err(message) => {
                    refused.push(raw_word);
                    errors.push(if words.len() == 1 {
                        message
                    } else {
                        format!("{}: {message}", shortened(raw_word))
                    });
                }
            }
        }
    });
    if !saved {
        recorder_save_failed(s);
        return;
    }
    let ui = &mut s.hex.shell.recorder_words;
    ui.new_word = TextEdit::new(refused.join("\n"));
    ui.word_error = refusals(errors);
}

fn start_edit(s: &mut State, word: &str) {
    let ui = &mut s.hex.shell.recorder_words;
    ui.editing = Some(word.to_owned());
    ui.edit_draft = TextEdit::new(word);
    ui.word_error = None;
}

fn cancel_edit(s: &mut State) {
    let ui = &mut s.hex.shell.recorder_words;
    ui.editing = None;
    ui.edit_draft = TextEdit::default();
    ui.word_error = None;
}

/// Changes the word editing began with. The saved list may have changed meanwhile, so the
/// word is found again there; when it is gone no word is changed and the draft stays.
fn save_edit(s: &mut State) {
    let Some(old) = s.hex.shell.recorder_words.editing.clone() else {
        return;
    };
    let raw = s.hex.shell.recorder_words.edit_draft.text.clone();
    let mut refused = None;
    let saved = save_config(s, |config| {
        let Some(index) = config.vocabulary.iter().position(|term| *term == old) else {
            refused = Some(WORD_GONE.to_owned());
            return;
        };
        match validate_word(&raw, &config.vocabulary, Some(index)) {
            Ok(word) => config.vocabulary[index] = word,
            Err(message) => refused = Some(message),
        }
    });
    if !saved {
        recorder_save_failed(s);
    } else if refused.is_some() {
        s.hex.shell.recorder_words.word_error = refused;
    } else {
        cancel_edit(s);
    }
}

fn remove_word(s: &mut State, word: &str) {
    let saved = save_config(s, |config| {
        if let Some(index) = config.vocabulary.iter().position(|term| term == word) {
            config.vocabulary.remove(index);
        }
    });
    if !saved {
        recorder_save_failed(s);
        return;
    }
    if s.hex.shell.recorder_words.editing.as_deref() == Some(word) {
        cancel_edit(s);
    }
    s.hex.shell.recorder_words.word_error = None;
}

fn framed_input(input: El, focused: bool, p: Palette) -> El {
    input
        .border(FRAME_W, if focused { p.accent } else { p.line })
        .radius(tokens::corner(CORNER_FIELD))
        .fill(p.card)
}

/// Codes and names to offer: with no search, the common ones and those already chosen; with
/// one, every match among the languages the recorder names, and any other saved code.
fn listed_languages(chosen: &[String], query: &str) -> Vec<(String, String)> {
    let known: Vec<(&str, &str)> = if query.is_empty() {
        LANGUAGES.to_vec()
    } else {
        named().collect()
    };
    let others = chosen
        .iter()
        .map(|code| (code.as_str(), language_name(code)))
        .filter(|(code, _)| !known.iter().any(|(id, _)| id == code));
    known
        .iter()
        .copied()
        .chain(others)
        .filter(|(id, name)| {
            sidenote::core::normalize_search_text(name).contains(query)
                || sidenote::core::normalize_search_text(id).contains(query)
        })
        .map(|(id, name)| (id.to_owned(), name.to_owned()))
        .collect()
}

fn allowed_languages_section(s: &State, k: &Kit, p: Palette) -> El {
    let ui = &s.hex.shell.recorder_words;
    let query = sidenote::core::normalize_search_text(&ui.language_query.text);
    let mut out = col().w_full().min_w(Space::X0).gap(Space::X8).child(
        TextInput::new(&ui.language_query)
            .placeholder("Search languages")
            .label("Search allowed languages")
            .height(COMPACT_INPUT_H)
            .on_edit(|s: &mut State| &mut s.hex.shell.recorder_words.language_query)
            .build(k)
            .key("allowed-language-search")
            .w_full(),
    );
    if let Some(error) = &ui.language_error {
        out = out.child(
            roles::SMALL
                .wrap(error, p.warn)
                .role("alert")
                .key("allowed-language-error"),
        );
    }
    let mut list = col().w_full().min_w(Space::X0).gap(Space::X6);
    for (id, name) in listed_languages(&s.config.allowed_languages, &query) {
        let selected = s.config.allowed_languages.contains(&id);
        let key = format!("allowed-language-{id}");
        list = list.child(
            pressable(
                row()
                    .w_full()
                    .min_w(Space::X0)
                    .gap(Space::X8)
                    .items_center()
                    .child(
                        roles::CONTROL.line(if selected { "\u{2611}" } else { "\u{2610}" }, p.ink),
                    )
                    .child(roles::CONTROL.wrap(name.clone(), p.ink)),
            )
            .key(key)
            .role("checkbox")
            .checked(selected)
            .label(name)
            .focus_ring(2.0, 2.0, p.accent)
            .on_press(move |s: &mut State| toggle_allowed_language(s, &id)),
        );
    }
    if query.is_empty() {
        out = out.child(
            roles::SMALL
                .wrap(
                    format!("Search to choose from {} languages.", named().count()),
                    p.soft,
                )
                .key("allowed-language-hint"),
        );
    }
    if s.config.allowed_languages.is_empty() {
        out = out.child(
            roles::SMALL
                .wrap(
                    "No languages selected: automatic detection may choose any language.",
                    p.soft,
                )
                .key("allowed-language-empty"),
        );
    }
    out.child(list)
}

fn edit_row(s: &State, k: &Kit, p: Palette) -> El {
    let ui = &s.hex.shell.recorder_words;
    let input = framed_input(
        TextInput::new(&ui.edit_draft)
            .plain()
            .label("Edit word to recognise")
            .height(COMPACT_INPUT_H)
            .on_edit(|s: &mut State| &mut s.hex.shell.recorder_words.edit_draft)
            .on_input_paste(|s: &mut State, content, _| {
                if !content.text().contains(word_break) {
                    return false;
                }
                s.hex
                    .shell
                    .recorder_words
                    .edit_draft
                    .paste(&single_word(content.text()));
                true
            })
            .on_submit(|s: &mut State, _| save_edit(s))
            .build(k)
            .key("recorder-word-edit-input"),
        ui.edit_draft.focused,
        p,
    )
    .grow(1.0)
    .min_w(EDIT_MIN_W);
    row()
        .key("recorder-word-edit-row")
        .w_full()
        .min_w(Space::X0)
        .flex_wrap()
        .items_center()
        .gaps(Space::X8, Space::X6)
        .child(input)
        .child(
            button("Save", "recorder-word-save", ButtonRole::Primary, p)
                .label("Save word")
                .focus_ring(2.0, 2.0, p.accent)
                .on_press(save_edit),
        )
        .child(
            button("Cancel", "recorder-word-cancel", ButtonRole::Secondary, p)
                .label("Cancel editing word")
                .focus_ring(2.0, 2.0, p.accent)
                .on_press(cancel_edit),
        )
}

fn words_section(s: &State, k: &Kit, p: Palette) -> El {
    let ui = &s.hex.shell.recorder_words;
    let at_limit = s.config.vocabulary.len() >= MAX_VOCABULARY_ENTRIES;
    let input = framed_input(
        TextArea::new(&ui.new_word)
            .plain()
            .placeholder("Word or phrase")
            .label("New word to recognise")
            .auto_grow(1, 5)
            .width(None)
            .on_edit(|s: &mut State| &mut s.hex.shell.recorder_words.new_word)
            .on_submit(|s: &mut State, _| add_word(s))
            .build(k)
            .key("recorder-word-input"),
        ui.new_word.focused,
        p,
    )
    .grow(1.0)
    .min_w(INPUT_MIN_W);
    let add = button("Add", "recorder-word-add", ButtonRole::Primary, p)
        .label("Add word to recognise")
        .focus_ring(2.0, 2.0, p.accent)
        .on_press(add_word);
    let mut out = col()
        .w_full()
        .min_w(Space::X0)
        .gap(Space::X8)
        .child(roles::SMALL.wrap(
            "Used by Parakeet, Whisper (first 500 characters) and Qwen3 ASR (first 1,000 characters). Models without a vocabulary or prompt slot ignore this list.",
            p.soft,
        ))
        .child(
            row()
                .w_full()
                .min_w(Space::X0)
                .flex_wrap()
                .items_center()
                .gaps(Space::X8, Space::X8)
                .child(input)
                .child(add),
        );
    if at_limit {
        out = out.child(
            roles::SMALL
                .wrap(
                    format!(
                        "Limit reached: {} of {MAX_VOCABULARY_ENTRIES} words. Remove a word to add another.",
                        s.config.vocabulary.len()
                    ),
                    p.warn,
                )
                .role("alert")
                .key("recorder-word-limit"),
        );
    }
    if let Some(error) = &ui.word_error {
        out = out.child(
            roles::SMALL
                .wrap(error, p.warn)
                .role("alert")
                .key("recorder-word-error"),
        );
    }
    if s.config.vocabulary.is_empty() {
        out = out.child(
            roles::SMALL
                .wrap("No words yet.", p.soft)
                .key("recorder-words-empty"),
        );
    }
    let editing = ui
        .editing
        .as_ref()
        .and_then(|word| s.config.vocabulary.iter().position(|term| term == word));
    if ui.editing.is_some() && editing.is_none() {
        out = out.child(edit_row(s, k, p));
    }
    for (i, word) in s.config.vocabulary.iter().enumerate() {
        if editing == Some(i) {
            out = out.child(edit_row(s, k, p));
        } else {
            let (edit_word, removed_word) = (word.clone(), word.clone());
            let edit_btn = pressable(roles::CONTROL.wrap("Edit", p.soft))
                .key(format!("recorder-word-edit-{i}"))
                .label(format!("Edit {word}"))
                .px(Space::X8)
                .py(Space::X2)
                .radius(tokens::corner(CORNER_ACTION))
                .hover(p.chip)
                .focus_ring(2.0, 2.0, p.accent)
                .on_press(move |s: &mut State| start_edit(s, &edit_word));
            let remove_btn = pressable(roles::CONTROL.wrap("Remove", p.soft))
                .key(format!("recorder-word-remove-{i}"))
                .label(format!("Remove {word}"))
                .px(Space::X8)
                .py(Space::X2)
                .radius(tokens::corner(CORNER_ACTION))
                .hover(p.chip)
                .focus_ring(2.0, 2.0, p.accent)
                .on_press(move |s: &mut State| remove_word(s, &removed_word));
            out = out.child(
                row()
                    .key(format!("recorder-word-row-{i}"))
                    .w_full()
                    .min_w(Space::X0)
                    .flex_wrap()
                    .items_center()
                    .gaps(Space::X8, Space::X4)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(Space::X0)
                            .child(roles::NAME.wrap(word.clone(), p.ink)),
                    )
                    .child(edit_btn)
                    .child(remove_btn),
            );
        }
    }
    out
}

pub(super) fn card(s: &State, k: &Kit, p: Palette) -> El {
    let mut allowed = col()
        .key("recorder-allowed-languages")
        .w_full()
        .min_w(Space::X0)
        .fill(highlight(s, "recorder-allowed-languages", p))
        .child(setting_row(
            s,
            "recorder-allowed-languages-row",
            ALLOWED_LANGUAGES_TITLE,
            "Limit automatic language detection for the built-in recorder. Leave empty to allow any language the model supports. Has no effect when a fixed language is chosen or the installed model does not support the chosen languages. Changes apply from the next recording.",
            row_action(
                allowed_summary(&s.config.allowed_languages),
                "recorder-allowed-languages-toggle",
                p,
            )
            .label(format!("{ALLOWED_LANGUAGES_TITLE}: {}", allowed_names(&s.config.allowed_languages)))
            .focus_ring(2.0, 2.0, p.accent)
            .on_press(|s: &mut State| {
                let ui = &mut s.hex.shell.recorder_words;
                ui.allowed_open = !ui.allowed_open;
            }),
            true,
            p,
        ));
    if s.hex.shell.recorder_words.allowed_open {
        allowed = allowed.child(allowed_languages_section(s, k, p).padding(Space::X14));
    }

    let mut words = col()
        .key("recorder-words")
        .w_full()
        .min_w(Space::X0)
        .fill(highlight(s, "recorder-words", p))
        .child(setting_row(
            s,
            "recorder-words-row",
            WORDS_TITLE,
            "Sidenote\u{2019}s own word list for the built-in recorder, separate from Hex\u{2019}s Names and terms list. Saving here never changes Hex\u{2019}s list. Changes apply from the next recording.",
            row_action(
                words_summary(&s.config.vocabulary),
                "recorder-words-toggle",
                p,
            )
            .label(WORDS_TITLE)
            .focus_ring(2.0, 2.0, p.accent)
            .on_press(|s: &mut State| {
                let ui = &mut s.hex.shell.recorder_words;
                ui.words_open = !ui.words_open;
            }),
            true,
            p,
        ));
    if s.hex.shell.recorder_words.words_open {
        words = words.child(words_section(s, k, p).padding(Space::X14));
    }

    settings_card(
        "Built-in recorder · Languages and words",
        col().w_full().min_w(Space::X0).child(allowed).child(words),
        p,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::hex::settings::{Page, navigate, tests::settings_runtime};
    use rune::{Key, KeyEvent, Runtime};
    use sidenote::core::Config;

    /// Tall enough that every control in the card can be pressed without scrolling.
    const TALL: (f32, f32) = (1280.0, 6000.0);

    /// Presses a control, then lets a section it opened finish growing: its controls stay
    /// clipped, and cannot be pressed, until then.
    fn tap(rt: &mut Runtime<State>, key: &str) {
        let Some((x, y)) = rt.find(key) else {
            panic!("missing control {key}");
        };
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.settle_all();
        rt.frame(0.0);
        rt.frame(0.25);
        rt.settle_all();
        rt.frame(0.0);
    }

    fn rect_of(elements: &[rune::ElementInfo], key: &str) -> [f32; 4] {
        elements
            .iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("missing element {key}"))
            .rect
    }

    fn setup_state(root: &std::path::Path) -> State {
        let mut state = State::new();
        state.store.root = root.to_path_buf();
        state.config = Config::load_in(root).unwrap_or_default();
        state.open_hex();
        navigate(&mut state, Page::Hex, 0);
        state.hex.settings_status_pending = false;
        state
    }

    #[test]
    fn defaults_are_empty_and_untouched_config_is_not_rewritten() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("config.json");
        let seed = r#"{"version":1,"features":{},"custom_note":"keep"}"#;
        std::fs::write(&config_path, seed).unwrap();
        let state = setup_state(root.path());
        let original = std::fs::read_to_string(&config_path).unwrap();
        assert!(original.contains("custom_note"));
        assert!(state.config.allowed_languages.is_empty());
        assert!(state.config.vocabulary.is_empty());
        let mut rt = settings_runtime(state, TALL);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("recorder-allowed-languages").is_some());
        assert!(rt.find("recorder-words").is_some());
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), original);
    }

    #[test]
    fn allowed_languages_toggle_preserves_other_settings_and_unknown_codes() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut initial = Config::load_in(root.path()).unwrap();
        initial.allowed_languages = vec!["fr".into()];
        initial.save(root.path()).unwrap();

        let state = setup_state(root.path());
        let mut rt = settings_runtime(state, TALL);
        tap(&mut rt, "recorder-allowed-languages-toggle");

        let mut external = Config::load_in(root.path()).unwrap();
        external.label_speakers = true;
        external.save(root.path()).unwrap();

        tap(&mut rt, "allowed-language-en");
        let disk = Config::load_in(root.path()).unwrap();
        assert_eq!(disk.allowed_languages, vec!["fr", "en"]);
        assert!(disk.label_speakers, "concurrent setting must be preserved");
    }

    #[test]
    fn words_add_edit_remove_and_refuse_invalid_entries_openly() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let state = setup_state(root.path());
        let mut rt = settings_runtime(state, TALL);
        tap(&mut rt, "recorder-words-toggle");

        tap(&mut rt, "recorder-word-add");
        assert_eq!(
            rt.state.hex.shell.recorder_words.word_error.as_deref(),
            Some("Enter a word or phrase.")
        );
        assert!(Config::vocabulary(root.path()).is_empty());

        rt.update(|s, _| {
            s.hex.shell.recorder_words.new_word = TextEdit::new("  AtlasDb  ");
        });
        tap(&mut rt, "recorder-word-add");
        assert_eq!(Config::vocabulary(root.path()), vec!["AtlasDb"]);

        rt.update(|s, _| {
            s.hex.shell.recorder_words.new_word = TextEdit::new("atlasdb");
        });
        tap(&mut rt, "recorder-word-add");
        assert_eq!(
            rt.state.hex.shell.recorder_words.word_error.as_deref(),
            Some("That word is already in the list.")
        );

        let too_long = "x".repeat(MAX_VOCABULARY_CHARS + 1);
        rt.update(|s, _| {
            s.hex.shell.recorder_words.new_word = TextEdit::new(too_long);
        });
        tap(&mut rt, "recorder-word-add");
        assert!(
            rt.state
                .hex
                .shell
                .recorder_words
                .word_error
                .as_deref()
                .is_some_and(|e| e.contains(&MAX_VOCABULARY_CHARS.to_string()))
        );

        tap(&mut rt, "recorder-word-edit-0");
        rt.update(|s, _| {
            s.hex.shell.recorder_words.edit_draft = TextEdit::new("atlasdb");
        });
        tap(&mut rt, "recorder-word-save");
        assert_eq!(Config::vocabulary(root.path()), vec!["atlasdb"]);

        let mut external = Config::load_in(root.path()).unwrap();
        external.live_transcript_for_agents = true;
        external.save(root.path()).unwrap();

        tap(&mut rt, "recorder-word-remove-0");
        let disk = Config::load_in(root.path()).unwrap();
        assert!(disk.vocabulary.is_empty());
        assert!(
            disk.live_transcript_for_agents,
            "concurrent setting must be preserved"
        );
    }

    #[test]
    fn an_edit_never_replaces_another_word_when_its_own_is_gone() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut initial = Config::load_in(root.path()).unwrap();
        initial.vocabulary = vec!["Atlas".into(), "Beacon".into()];
        initial.save(root.path()).unwrap();
        let mut rt = settings_runtime(setup_state(root.path()), TALL);
        tap(&mut rt, "recorder-words-toggle");
        tap(&mut rt, "recorder-word-edit-0");

        let mut external = Config::load_in(root.path()).unwrap();
        external.vocabulary = vec!["Beacon".into()];
        external.save(root.path()).unwrap();
        rt.update(|s, _| s.hex.shell.recorder_words.edit_draft = TextEdit::new("Atlas Two"));
        tap(&mut rt, "recorder-word-save");

        assert_eq!(Config::vocabulary(root.path()), vec!["Beacon"]);
        let ui = &rt.state.hex.shell.recorder_words;
        assert_eq!(ui.word_error.as_deref(), Some(WORD_GONE));
        assert_eq!(ui.edit_draft.text, "Atlas Two");
        assert!(rt.find("recorder-word-edit-input").is_some());
    }

    #[test]
    fn search_offers_every_language_the_recorder_names() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut rt = settings_runtime(setup_state(root.path()), TALL);
        tap(&mut rt, "recorder-allowed-languages-toggle");
        assert!(rt.find("allowed-language-fr").is_none());
        rt.update(|s, _| {
            s.hex.shell.recorder_words.language_query = TextEdit::new("french");
        });
        rt.settle_all();
        rt.frame(0.01);
        tap(&mut rt, "allowed-language-fr");
        assert_eq!(Config::allowed_languages(root.path()), vec!["fr"]);
        for (code, _) in named() {
            assert!(
                listed_languages(&[], code).iter().any(|(id, _)| id == code),
                "{code}"
            );
        }
    }

    #[test]
    fn word_limit_is_shown_and_refuses_new_entries() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut initial = Config::load_in(root.path()).unwrap();
        initial.vocabulary = (0..MAX_VOCABULARY_ENTRIES)
            .map(|i| format!("word-{i}"))
            .collect();
        initial.save(root.path()).unwrap();

        let state = setup_state(root.path());
        let mut rt = settings_runtime(state, TALL);
        tap(&mut rt, "recorder-words-toggle");
        assert!(rt.find("recorder-word-limit").is_some());

        rt.update(|s, _| {
            s.hex.shell.recorder_words.new_word = TextEdit::new("one-too-many");
        });
        tap(&mut rt, "recorder-word-add");
        assert!(
            rt.state
                .hex
                .shell
                .recorder_words
                .word_error
                .as_deref()
                .is_some_and(|e| e.contains("Limit reached"))
        );
        assert_eq!(
            Config::vocabulary(root.path()).len(),
            MAX_VOCABULARY_ENTRIES
        );
    }

    #[test]
    fn failed_save_keeps_typed_text_and_reports_error() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut state = setup_state(root.path());
        std::fs::remove_file(root.path().join("config.json")).unwrap();
        std::fs::create_dir(root.path().join("config.json")).unwrap();
        state.hex.shell.recorder_words.words_open = true;
        state.hex.shell.recorder_words.new_word = TextEdit::new("KeepThisWord");
        let mut rt = settings_runtime(state, TALL);
        tap(&mut rt, "recorder-word-add");
        assert_eq!(
            rt.state.feature_error.as_deref(),
            Some("Could not save recorder settings. Try again.")
        );
        assert_eq!(
            rt.state.hex.shell.recorder_words.new_word.text,
            "KeepThisWord"
        );
        assert!(rt.state.config.vocabulary.is_empty());

        rt.update(|s, _| {
            s.config.allowed_languages.clear();
            s.hex.shell.recorder_words.allowed_open = true;
        });
        rt.settle_all();
        rt.frame(0.01);
        tap(&mut rt, "allowed-language-en");
        assert!(rt.state.config.allowed_languages.is_empty());
        assert_eq!(
            rt.state.feature_error.as_deref(),
            Some("Could not save recorder settings. Try again.")
        );
    }

    #[test]
    fn keyboard_only_can_add_word_and_toggle_language() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let state = setup_state(root.path());
        let mut rt = settings_runtime(state, TALL);
        rt.update(|_, tx| tx.focus("recorder-words-toggle", true));
        rt.key(KeyEvent::from(Key::Enter));
        rt.settle_all();
        rt.frame(0.01);
        assert!(rt.state.hex.shell.recorder_words.words_open);

        rt.update(|_, tx| tx.focus("recorder-word-input", true));
        rt.settle_all();
        rt.frame(0.01);
        for ch in "Sidenote".chars() {
            rt.key(KeyEvent::from(Key::Text(ch.to_string())));
        }
        rt.key(KeyEvent::from(Key::Enter));
        rt.settle_all();
        rt.frame(0.01);
        assert_eq!(Config::vocabulary(root.path()), vec!["Sidenote"]);

        rt.update(|_, tx| tx.focus("recorder-allowed-languages-toggle", true));
        rt.key(KeyEvent::from(Key::Text(" ".into())));
        rt.settle_all();
        rt.frame(0.01);
        assert!(rt.state.hex.shell.recorder_words.allowed_open);

        rt.update(|_, tx| tx.focus("allowed-language-hi", true));
        rt.key(KeyEvent::from(Key::Text(" ".into())));
        rt.settle_all();
        rt.frame(0.01);
        assert_eq!(Config::allowed_languages(root.path()), vec!["hi"]);
    }

    fn paste_words(rt: &mut Runtime<State>, text: &str) {
        tap(rt, "recorder-word-input");
        rt.paste(text);
        rt.settle_all();
        rt.frame(0.0);
        tap(rt, "recorder-word-add");
    }

    #[test]
    fn pasted_lines_save_separately_and_edit_paste_stays_one_phrase() {
        let _scoped = crate::test_paths::scoped();
        for newline in ["\n", "\r\n"] {
            let root = tempfile::tempdir().unwrap();
            let mut rt = settings_runtime(setup_state(root.path()), TALL);
            tap(&mut rt, "recorder-words-toggle");
            paste_words(&mut rt, &["Orbit", "Blue moon", "Dust"].join(newline));
            assert_eq!(
                Config::vocabulary(root.path()),
                ["Orbit", "Blue moon", "Dust"]
            );
            assert!(rt.state.hex.shell.recorder_words.new_word.text.is_empty());

            tap(&mut rt, "recorder-word-edit-0");
            tap(&mut rt, "recorder-word-edit-input");
            rt.key(KeyEvent::from(Key::End));
            rt.paste(format!("{newline}star\tfield"));
            tap(&mut rt, "recorder-word-save");
            assert_eq!(
                Config::vocabulary(root.path()),
                ["Orbit star field", "Blue moon", "Dust"]
            );
        }
    }

    #[test]
    fn mixed_paste_keeps_only_refused_lines_and_explains_each() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut rt = settings_runtime(setup_state(root.path()), TALL);
        tap(&mut rt, "recorder-words-toggle");
        paste_words(&mut rt, "Blue moon");
        let long = "z".repeat(MAX_VOCABULARY_CHARS + 1);
        paste_words(
            &mut rt,
            &format!("Comet\tBLUE MOON\n \n{long}\ncomet\tDust"),
        );
        assert_eq!(
            Config::vocabulary(root.path()),
            ["Blue moon", "Comet", "Dust"]
        );
        let ui = &rt.state.hex.shell.recorder_words;
        assert_eq!(ui.new_word.text, format!("BLUE MOON\n{long}\ncomet"));
        let error = ui.word_error.as_deref().unwrap();
        for duplicate in ["BLUE MOON", "comet"] {
            assert!(error.contains(&format!("{duplicate}: That word is already in the list.")));
        }
        let start = "z".repeat(SHOWN_WORD_CHARS);
        assert!(error.contains(&format!(
            "{start}\u{2026}: Words must be {MAX_VOCABULARY_CHARS}"
        )));
        assert!(!error.contains(&long));
    }

    #[test]
    fn many_refused_lines_are_counted_and_all_stay_in_the_box() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut rt = settings_runtime(setup_state(root.path()), TALL);
        tap(&mut rt, "recorder-words-toggle");
        let lines = ["Comet"; 7].join("\n");
        paste_words(&mut rt, &lines);
        assert_eq!(Config::vocabulary(root.path()), ["Comet"]);
        let ui = &rt.state.hex.shell.recorder_words;
        assert_eq!(ui.new_word.text, ["Comet"; 6].join("\n"));
        let error = ui.word_error.as_deref().unwrap();
        assert_eq!(error.lines().count(), SHOWN_REFUSALS + 1);
        assert!(error.ends_with("3 more were not added either."));
    }

    #[test]
    fn pasted_batch_respects_remaining_space_on_disk() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut rt = settings_runtime(setup_state(root.path()), TALL);
        tap(&mut rt, "recorder-words-toggle");
        let mut external = Config::load_in(root.path()).unwrap();
        external.vocabulary = (0..MAX_VOCABULARY_ENTRIES - 1)
            .map(|i| format!("term-{i}"))
            .collect();
        external.save(root.path()).unwrap();
        paste_words(&mut rt, "Last\nExtra");
        let saved = Config::vocabulary(root.path());
        assert_eq!(saved.len(), MAX_VOCABULARY_ENTRIES);
        assert_eq!(saved.last().unwrap(), "Last");
        let ui = &rt.state.hex.shell.recorder_words;
        assert_eq!(ui.new_word.text, "Extra");
        assert!(
            ui.word_error
                .as_deref()
                .unwrap()
                .contains("Extra: Limit reached")
        );
    }

    #[test]
    fn full_language_selection_fits_the_card_at_both_widths() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let codes: Vec<String> = [
            "en", "hi", "es", "fr", "it", "de", "pt", "ja", "ko", "zh", "ru", "nl", "pl", "ar",
            "sv", "tr",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(codes.len(), MAX_ALLOWED_LANGUAGES);
        assert_eq!(allowed_summary(&codes[..1]), "English");
        assert_eq!(allowed_summary(&codes[..2]), "English, Hindi");
        assert_eq!(allowed_summary(&codes), "16 languages");
        for size in [(1280.0, 900.0), (390.0, 844.0)] {
            let mut state = setup_state(root.path());
            state.config.allowed_languages.clone_from(&codes);
            let rt = settings_runtime(state, size);
            let elements = rt.elements();
            let card = rect_of(&elements, "recorder-allowed-languages");
            let button = rect_of(&elements, "recorder-allowed-languages-toggle");
            assert!(
                button[0] >= card[0] - 1.0 && button[0] + button[2] <= card[0] + card[2] + 1.0,
                "button {button:?} outside card {card:?} at {size:?}"
            );
        }
    }

    #[test]
    fn narrow_window_fits_both_sections() {
        let _scoped = crate::test_paths::scoped();
        let root = tempfile::tempdir().unwrap();
        let mut state = setup_state(root.path());
        state.config.allowed_languages = vec!["en".into(), "hi".into()];
        state.config.vocabulary = vec!["SuperLongProjectTermForNarrowViewportCheck".into()];
        state.hex.shell.recorder_words.allowed_open = true;
        state.hex.shell.recorder_words.words_open = true;
        let mut rt = settings_runtime(state, (390.0, 844.0));
        rt.settle_all();
        rt.frame(0.0);
        let elements = rt.elements();
        let pane = rect_of(&elements, "hex-pane");
        for key in [
            "recorder-allowed-languages",
            "recorder-words",
            "recorder-word-input",
            "recorder-word-add",
            "recorder-word-row-0",
        ] {
            let rect = rect_of(&elements, key);
            assert!(
                rect[0] + rect[2] <= pane[0] + pane[2] + 1.0,
                "{key} overflows narrow pane: {rect:?} vs {pane:?}"
            );
        }
    }
}
