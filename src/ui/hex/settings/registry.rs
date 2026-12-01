//! Settings metadata. Only Updates is wired into the existing Settings body.
use super::super::super::updates;
use super::{El, Palette, State};
use std::{collections::HashSet, sync::LazyLock};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Section {
    General,
    Recording,
    Transcription,
    Dictation,
    Ai,
    Appearance,
    Notifications,
    Privacy,
    Tasks,
    People,
    Updates,
    About,
    Sync,
}

const TABS: &[(Section, &str)] = &[
    (
        Section::General,
        "preferences features downloads experimental",
    ),
    (Section::Recording, "meetings call-apps automation advanced"),
    (
        Section::Transcription,
        "languages models names-and-terms processing-location advanced",
    ),
    (
        Section::Dictation,
        "general shortcuts speech-model advanced",
    ),
    (
        Section::Ai,
        "summaries ask models processing connections advanced daily-check",
    ),
    (Section::Appearance, "theme language"),
    (Section::Notifications, "sounds recording-indicator"),
    (Section::Privacy, "what-is-sent retention files"),
    (Section::Tasks, "preferences"),
    (Section::People, "teams"),
    (Section::Updates, "application source what-changed"),
    (Section::About, "version troubleshooting"),
    (Section::Sync, "devices pairing folder"),
];

#[derive(Clone, Copy)]
struct Route {
    section: Section,
    tab: &'static str,
    group: &'static str,
}

impl Route {
    const fn new(section: Section, tab: &'static str, group: &'static str) -> Self {
        Self {
            section,
            tab,
            group,
        }
    }

    fn legacy_alias(self) -> &'static str {
        match (self.section, self.tab, self.group) {
            (Section::General, "preferences", "you") => "Profile",
            (Section::Ai, "summaries", "prompts") => "Prompts",
            (Section::Ai, "advanced", "annotations") => "Annotations",
            _ => "",
        }
    }
}

type Renderer = fn(&State, Palette) -> El;

#[derive(Clone, Copy)]
enum Control {
    Action(Renderer),
    Choice(Renderer),
    ReadOnly(Renderer),
}

#[derive(Clone, Copy)]
struct Availability {
    updates_supported: bool,
}
const UPDATES_SUPPORTED: Availability = Availability {
    updates_supported: true,
};

#[derive(Clone, Copy)]
struct Entry {
    id: &'static str,
    route: Route,
    label: &'static str,
    help: &'static str,
    words: &'static [&'static str],
    control: Control,
    available: fn(Availability) -> bool,
    order: u16,
    save_group: Option<&'static str>,
    child_ids: &'static [&'static str],
}

pub(super) const APPLICATION_KEY: &str = "updates-section";
pub(super) const SOURCE_KEY: &str = "update-source";
const APPLICATION: &str = "application";
const SOURCE: &str = "source";
const APPLICATION_ROUTE: Route = Route::new(Section::Updates, APPLICATION, "application");
const EXPECTED_UPDATE_TABS: &[(Section, &str)] =
    &[(Section::Updates, APPLICATION), (Section::Updates, SOURCE)];

static UPDATES: LazyLock<[Entry; 3]> = LazyLock::new(|| {
    let entries = [
        Entry {
            id: "update-version",
            route: APPLICATION_ROUTE,
            label: "Installed version",
            help: "See the installed app version and check for updates.",
            words: &["update", "check now", "check for updates"],
            control: Control::Action(updates::section),
            available: |context| context.updates_supported,
            order: 0,
            save_group: None,
            child_ids: &["update-check", APPLICATION_KEY],
        },
        Entry {
            id: "update-channel",
            route: APPLICATION_ROUTE,
            label: "Update channel",
            help: "Choose which releases the app checks for.",
            words: &["stable", "prerelease", "latest"],
            control: Control::Choice(updates::section),
            available: |context| context.updates_supported,
            order: 1,
            save_group: None,
            child_ids: &[
                "update-channel-stable",
                "update-channel-dev",
                "update-channel-latest",
            ],
        },
        Entry {
            id: SOURCE_KEY,
            route: Route::new(Section::Updates, SOURCE, "source"),
            label: "Update source",
            help: "See where the app downloads its updates.",
            words: &["update folder", "release feed"],
            control: Control::ReadOnly(updates::source),
            available: |context| context.updates_supported,
            order: 2,
            save_group: None,
            child_ids: &[],
        },
    ];
    debug_assert_eq!(validate(&entries, EXPECTED_UPDATE_TABS), Ok(()));
    entries
});

fn resolve<'a>(entries: &'a [Entry], key: &str) -> Option<&'a Entry> {
    entries
        .iter()
        .find(|row| row.id == key || row.child_ids.contains(&key))
}

pub(super) fn render_updates(s: &State, p: Palette, key: &str) -> El {
    // The current producer renders Application as a unit, including its platform fallback.
    let row = resolve(UPDATES.as_slice(), key).expect("registered Updates row");
    match row.control {
        Control::Action(render) | Control::Choice(render) | Control::ReadOnly(render) => {
            render(s, p)
        }
    }
}

pub(super) fn matches_text(text: &str, query: &str) -> bool {
    let haystack = text.to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| haystack.contains(word))
}

fn search<'a>(entries: &'a [Entry], context: Availability, query: &str) -> Vec<&'a Entry> {
    let mut hits: Vec<_> = entries
        .iter()
        .filter(|row| row.route.section != Section::Sync && (row.available)(context))
        .filter(|row| {
            let text = format!(
                "{} {} {} {}",
                row.label,
                row.help,
                row.route.legacy_alias(),
                row.words.join(" ")
            );
            matches_text(&text, query)
        })
        .collect();
    hits.sort_by_key(|row| row.order);
    hits
}

#[derive(Debug, PartialEq, Eq)]
enum Invalid {
    Metadata(&'static str),
    DuplicateId(&'static str),
    EmptyTab(Section, &'static str),
}

fn validate(entries: &[Entry], expected: &[(Section, &'static str)]) -> Result<(), Invalid> {
    let mut ids = HashSet::new();
    for row in entries {
        let route = row.route;
        let valid_tab = TABS.iter().any(|(section, tabs)| {
            *section == route.section && tabs.split_ascii_whitespace().any(|tab| tab == route.tab)
        });
        if !valid_tab
            || [row.id, route.group, row.label, row.help]
                .iter()
                .any(|text| text.trim().is_empty())
            || row.words.is_empty()
            || row.words.iter().any(|word| word.trim().is_empty())
            || row.save_group.is_some_and(|group| group.trim().is_empty())
        {
            return Err(Invalid::Metadata(row.id));
        }
        for id in std::iter::once(row.id).chain(row.child_ids.iter().copied()) {
            if !ids.insert(id) {
                return Err(Invalid::DuplicateId(id));
            }
        }
    }
    let eligible = search(entries, UPDATES_SUPPORTED, "");
    for &(section, tab) in expected {
        if !eligible
            .iter()
            .any(|row| (row.route.section, row.route.tab) == (section, tab))
        {
            return Err(Invalid::EmptyTab(section, tab));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_registry_has_both_pilot_tabs_and_searches_every_row() {
        assert_eq!(validate(UPDATES.as_slice(), EXPECTED_UPDATE_TABS), Ok(()));
        let entries = [UPDATES[2], UPDATES[0], UPDATES[1]];
        let hits = search(&entries, UPDATES_SUPPORTED, "UPDATE");
        let ids: Vec<_> = hits.iter().map(|row| row.id).collect();
        assert_eq!(ids, ["update-version", "update-channel", "update-source"]);
        for row in entries {
            for query in std::iter::once(row.label).chain(row.words.iter().copied()) {
                let matches = search(&entries, UPDATES_SUPPORTED, query);
                assert!(
                    matches.iter().any(|hit| hit.id == row.id),
                    "missing {}",
                    row.id
                );
            }
        }
        let version = resolve(&entries, APPLICATION_KEY).unwrap();
        assert_eq!(version.id, "update-version");
    }

    #[test]
    fn rejects_missing_metadata_and_invalid_routes() {
        let row = UPDATES[0];
        for route in [
            Route::new(Section::Updates, "", row.route.group),
            Route::new(Section::About, APPLICATION, row.route.group),
            Route::new(Section::Updates, APPLICATION, ""),
        ] {
            assert_eq!(
                validate(&[Entry { route, ..row }], &[]),
                Err(Invalid::Metadata(row.id))
            );
        }
        for bad in [
            Entry { id: " ", ..row },
            Entry { words: &[], ..row },
            Entry {
                words: &[" "],
                ..row
            },
            Entry { label: "", ..row },
            Entry { help: "", ..row },
            Entry {
                save_group: Some(" "),
                ..row
            },
        ] {
            assert_eq!(validate(&[bad], &[]), Err(Invalid::Metadata(bad.id)));
        }
    }

    #[test]
    fn rejects_duplicate_canonical_or_child_ids() {
        let row = UPDATES[0];
        assert_eq!(
            validate(&[row, row], &[]),
            Err(Invalid::DuplicateId("update-version"))
        );
        let collision = Entry {
            id: "update-check",
            ..UPDATES[1]
        };
        assert_eq!(
            validate(&[row, collision], &[]),
            Err(Invalid::DuplicateId("update-check"))
        );
    }

    #[test]
    fn an_unavailable_row_cannot_fill_a_required_tab() {
        let unavailable = Entry {
            available: |_| false,
            ..UPDATES[2]
        };
        assert_eq!(
            validate(&[UPDATES[0], unavailable], EXPECTED_UPDATE_TABS),
            Err(Invalid::EmptyTab(Section::Updates, SOURCE))
        );
        let unsupported = Availability {
            updates_supported: false,
        };
        assert!(search(UPDATES.as_slice(), unsupported, "update").is_empty());
    }

    #[test]
    fn legacy_group_aliases_find_their_row_and_dev_rows_stay_hidden() {
        let mut row = UPDATES[0];
        for (section, tab, group, alias) in [
            (Section::General, "preferences", "you", "Profile"),
            (Section::Ai, "summaries", "prompts", "Prompts"),
            (Section::Ai, "advanced", "annotations", "Annotations"),
        ] {
            assert!(search(&[row], UPDATES_SUPPORTED, alias).is_empty());
            row.route = Route::new(section, tab, group);
            assert_eq!(search(&[row], UPDATES_SUPPORTED, alias)[0].id, row.id);
        }
        row.route = Route::new(Section::Sync, "devices", "devices");
        assert!((row.available)(UPDATES_SUPPORTED));
        assert!(search(&[row], UPDATES_SUPPORTED, row.label).is_empty());
    }
}
