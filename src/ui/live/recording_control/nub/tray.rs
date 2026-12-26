//! The tray icon shown while a meeting runs. It reaches the nub's actions from the keyboard and
//! with a screen reader, which the nub cannot do because it never takes focus.
use super::{
    Act, Asked, Face, MarkScreen, RecordingStatus, State, current, made, running, send, show_ask,
    show_note, window,
};
use rune::{Tray, TrayEvent, TrayIcon, TrayItem, TraySpec, Tx};
use std::cell::RefCell;

const NOTE: &str = "note";
const ASK: &str = "ask";
const ACTS: [(&str, Act); 6] = [
    ("pause", Act::Pause),
    ("resume", Act::Resume),
    ("highlight", Act::Highlight),
    ("mark", Act::Mark),
    ("stop-marking", Act::StopMark),
    ("stop", Act::Stop),
];

/// The menu for this meeting. Each row carries the meeting it was made for.
pub(super) fn items(face: &Face) -> Vec<TrayItem> {
    let mut items = Vec::new();
    if let Some(sign) = &face.screen
        && sign.active()
    {
        let label = if sign.saving {
            "Saving screen recording\u{2026}"
        } else {
            "Stop screen recording"
        };
        items.push(TrayItem::action(format!("screen:{}", sign.id()), label).enabled(!sign.saving));
    }
    let Some(meeting) = &face.meeting else {
        return items;
    };
    let row = |id: &str, label: &str| TrayItem::action(format!("{id}:{meeting}"), label);
    let ready = face.off.is_none() && !face.busy && !face.stopping;
    items.extend([
        if face.status == RecordingStatus::Paused {
            row("resume", "Resume").enabled(ready)
        } else {
            row("pause", "Pause").enabled(ready)
        },
        row("highlight", "Highlight this moment").enabled(ready),
    ]);
    let marking = face.marking().is_some();
    if marking {
        items.push(row("stop-marking", "Stop marking the screen"));
    } else if let Some(mark) = &face.mark {
        items.push(row("mark", "Mark the screen").enabled(*mark == MarkScreen::Start));
    }
    items.extend([
        TrayItem::Separator,
        row(NOTE, "Open the live note"),
        row(ASK, "Ask live"),
    ]);
    if !marking {
        items.extend([
            TrayItem::Separator,
            row(
                "stop",
                if face.screen.is_some() {
                    "Stop meeting"
                } else {
                    "Stop"
                },
            )
            .enabled(ready),
        ]);
    }
    items
}

/// Does what the picked row says, through the functions the nub's own buttons use.
pub(super) fn picked(s: &mut State, id: &str, tx: &mut Tx) {
    let Some((name, meeting)) = id.split_once(':') else {
        return;
    };
    if name == "screen" {
        s.stop_screen(meeting);
        return;
    }
    if matches!(name, NOTE | ASK) && current(s) == Some(meeting) {
        let show = if name == ASK { show_ask } else { show_note };
        show(s, tx);
        if let Some(app) = window::handle() {
            app.open();
        }
    }
    if let Some((_, act)) = ACTS.iter().find(|(id, _)| *id == name) {
        let (act, asked) = (*act, meeting.to_owned());
        if let Some(nub) = made() {
            nub.update(move |nub, _| {
                if nub.shown {
                    nub.asked = Some(Asked::new(act, asked));
                }
            });
        }
        send(s, act, meeting);
    }
}

pub(super) fn menu(s: &State) -> Option<Vec<TrayItem>> {
    let screen = s.screen_recording.sign().filter(|sign| sign.active());
    let face = running(s).or_else(|| screen.is_some().then(|| Face::alone(s)))?;
    Some(items(&Face { screen, ..face }))
}

fn make(menu: Vec<TrayItem>) -> Option<Tray> {
    let small = TrayIcon::from_png(include_bytes!("../../../../../assets/icon/png/16.png"));
    let large = TrayIcon::from_png(include_bytes!("../../../../../assets/icon/png/32.png"));
    let icon = small.ok()?.with_representation(large.ok()?);
    let spec = TraySpec::new("sidenote-meeting", "SideNote", icon)
        .tooltip(
            if menu
                .iter()
                .any(|row| matches!(row, TrayItem::Action { id, .. } if id.starts_with("screen:")))
            {
                "SideNote recording"
            } else {
                "SideNote meeting"
            },
        )
        .menu(menu)
        .menu_on_primary_click(true);
    let event = |event: TrayEvent| {
        if let (TrayEvent::Menu(id), Some(app)) = (event, window::handle()) {
            app.update(move |s: &mut State, tx: &mut Tx| picked(s, &id, tx));
        }
    };
    Tray::new(spec, event).ok()
}

thread_local! {
    static TRAY: RefCell<Option<(Vec<TrayItem>, Option<Tray>)>> = const { RefCell::new(None) };
}

/// Shows, updates or removes the icon. Runs on every app poll and stops early when nothing changed.
pub(in crate::ui) fn sync(s: &State) {
    let next = menu(s);
    TRAY.with_borrow_mut(|tray| match (next, tray.as_mut()) {
        (None, _) => *tray = None,
        (Some(next), Some((last, icon))) => {
            if *last != next {
                if let Some(icon) = icon {
                    icon.set_menu(next.clone());
                }
                *last = next;
            }
        }
        (Some(next), None) => *tray = Some((next.clone(), make(next))),
    });
}
