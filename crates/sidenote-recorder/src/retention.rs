//! Ported from Hex `src/meeting/retention.rs` and the `MeetingRetention` choices in Hex `src/app_settings/meetings.rs` (@007218615, MIT; see `THIRD_PARTY_NOTICES.md` at the repository root).
//! Adapted to Sidenote types; Hex-default behaviour is preserved. Hex stores `retention_applies` and `audio_removed_at_ms` as typed manifest fields; Sidenote's manifest keeps unmodelled fields in `extra`, so this port reads them there. Moving expired meetings to the Trash stays in the app, which owns the meetings directory policy.

use crate::folder::{MeetingManifest, MeetingStatus};

/// How long finished meetings are kept. Hex's four choices, with Hex's default.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MeetingRetention {
    Day,
    Week,
    Month,
    #[default]
    Forever,
}

impl MeetingRetention {
    /// Every retention choice, in Hex's order.
    pub const ALL: [Self; 4] = [Self::Day, Self::Week, Self::Month, Self::Forever];

    /// The default for meetings recorded since retention began.
    pub const DEFAULT: Self = Self::Day;

    /// This choice's label, as Hex shows it.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Day => "24 hours",
            Self::Week => "7 days",
            Self::Month => "30 days",
            Self::Forever => "Forever",
        }
    }

    /// This choice's maximum age in milliseconds; `None` keeps meetings forever.
    pub const fn max_age_ms(self) -> Option<u64> {
        const DAY_MS: u64 = 24 * 60 * 60 * 1_000;
        match self {
            Self::Day => Some(DAY_MS),
            Self::Week => Some(7 * DAY_MS),
            Self::Month => Some(30 * DAY_MS),
            Self::Forever => None,
        }
    }
}

/// Whether `manifest` was recorded after retention began (Hex's `retention_applies`).
fn retention_applies(manifest: &MeetingManifest) -> bool {
    manifest
        .extra
        .get("retention_applies")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

/// When `manifest`'s audio was removed (Hex's `audio_removed_at_ms`), if it was.
fn audio_removed_at_ms(manifest: &MeetingManifest) -> Option<u64> {
    manifest
        .extra
        .get("audio_removed_at_ms")
        .and_then(serde_json::Value::as_u64)
}

/// How long `manifest` is kept: the retention the user chose, else [`MeetingRetention::DEFAULT`] for meetings recorded since it began, and older meetings for good.
pub fn retention_for(
    manifest: &MeetingManifest,
    chosen: Option<MeetingRetention>,
) -> MeetingRetention {
    chosen.unwrap_or(if retention_applies(manifest) {
        MeetingRetention::DEFAULT
    } else {
        MeetingRetention::Forever
    })
}

/// Whether a finished meeting outlived its retention, counted from when it ended (or, with no end, started). A meeting that records or transcribes never has.
pub fn expired(
    manifest: &MeetingManifest,
    status: MeetingStatus,
    chosen: Option<MeetingRetention>,
    now_ms: u64,
) -> bool {
    !status.is_active()
        && retention_for(manifest, chosen)
            .max_age_ms()
            .is_some_and(|max_age_ms| {
                let ended = manifest.ended_at_ms.unwrap_or(manifest.created_at_ms);
                now_ms.saturating_sub(ended) > max_age_ms
            })
}

/// The expired meetings in `meetings`, leaving out `pending` ones.
pub fn expired_meetings<'a>(
    meetings: &'a [MeetingManifest],
    chosen: Option<MeetingRetention>,
    pending: &[String],
    now_ms: u64,
) -> Vec<&'a str> {
    meetings
        .iter()
        .filter(|meeting| !pending.contains(&meeting.id))
        .filter(|meeting| expired(meeting, meeting.status, chosen, now_ms))
        .map(|meeting| meeting.id.as_str())
        .collect()
}

/// Whether a finished meeting's audio outlived a separate audio retention, counted from when it ended (or, with no end, started). Only a Complete meeting with its final transcript published and no audio removed yet can.
pub fn audio_expired(
    manifest: &MeetingManifest,
    status: MeetingStatus,
    chosen: Option<MeetingRetention>,
    now_ms: u64,
) -> bool {
    status == MeetingStatus::Complete
        && audio_removed_at_ms(manifest).is_none()
        && chosen
            .and_then(MeetingRetention::max_age_ms)
            .is_some_and(|max_age_ms| {
                let ended = manifest.ended_at_ms.unwrap_or(manifest.created_at_ms);
                now_ms.saturating_sub(ended) > max_age_ms
            })
}

/// The meetings in `meetings` whose audio outlived `chosen`, leaving out `pending` ones.
pub fn audio_expired_meetings<'a>(
    meetings: &'a [MeetingManifest],
    chosen: MeetingRetention,
    pending: &[String],
    now_ms: u64,
) -> Vec<&'a str> {
    meetings
        .iter()
        .filter(|meeting| !pending.contains(&meeting.id))
        .filter(|meeting| audio_expired(meeting, meeting.status, Some(chosen), now_ms))
        .map(|meeting| meeting.id.as_str())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::folder::TrackManifest;

    fn manifest(id: &str, status: MeetingStatus, ended: Option<u64>) -> MeetingManifest {
        MeetingManifest {
            schema_version: 1,
            id: id.to_owned(),
            title: id.to_owned(),
            status,
            created_at_ms: 1_000,
            ended_at_ms: ended,
            duration_ms: None,
            system: TrackManifest {
                file: "system.wav".to_owned(),
                ..TrackManifest::default()
            },
            microphone: TrackManifest {
                file: "microphone.wav".to_owned(),
                ..TrackManifest::default()
            },
            error: None,
            app: None,
            tags: Vec::new(),
            extra: serde_json::Map::new(),
        }
    }

    #[test]
    fn expiry_counts_from_the_end_and_never_for_active_meetings() {
        let day_ms = MeetingRetention::Day.max_age_ms().unwrap_or(0);
        let done = manifest("1", MeetingStatus::Complete, Some(2_000));
        assert!(!expired(
            &done,
            done.status,
            Some(MeetingRetention::Day),
            2_000 + day_ms
        ));
        assert!(expired(
            &done,
            done.status,
            Some(MeetingRetention::Day),
            2_000 + day_ms + 1
        ));
        let active = manifest("2", MeetingStatus::Recording, Some(2_000));
        assert!(!expired(
            &active,
            active.status,
            Some(MeetingRetention::Day),
            u64::MAX
        ));
        assert!(!expired(
            &done,
            done.status,
            Some(MeetingRetention::Forever),
            u64::MAX
        ));
        assert!(!expired(&done, done.status, None, u64::MAX));
    }

    #[test]
    fn default_retention_applies_only_since_retention_began() {
        let mut done = manifest("1", MeetingStatus::Complete, Some(0));
        assert_eq!(retention_for(&done, None), MeetingRetention::Forever);
        done.extra.insert(
            "retention_applies".to_owned(),
            serde_json::Value::Bool(true),
        );
        assert_eq!(retention_for(&done, None), MeetingRetention::DEFAULT);
        assert_eq!(
            retention_for(&done, Some(MeetingRetention::Week)),
            MeetingRetention::Week
        );
    }

    #[test]
    fn audio_expiry_needs_complete_and_no_prior_removal() {
        let mut done = manifest("1", MeetingStatus::Complete, Some(0));
        assert!(audio_expired(
            &done,
            done.status,
            Some(MeetingRetention::Day),
            u64::MAX
        ));
        done.extra.insert(
            "audio_removed_at_ms".to_owned(),
            serde_json::Value::from(5_u64),
        );
        assert!(!audio_expired(
            &done,
            done.status,
            Some(MeetingRetention::Day),
            u64::MAX
        ));
        let pending = manifest("2", MeetingStatus::Transcribing, Some(0));
        assert!(!audio_expired(
            &pending,
            pending.status,
            Some(MeetingRetention::Day),
            u64::MAX
        ));
        let meetings = vec![manifest("3", MeetingStatus::Complete, Some(0))];
        assert_eq!(
            expired_meetings(
                &meetings,
                Some(MeetingRetention::Day),
                &["3".to_owned()],
                u64::MAX
            ),
            Vec::<&str>::new()
        );
    }
}
