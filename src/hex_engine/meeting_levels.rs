//! Read-only live meeting levels from Hex's authenticated loopback API.
use super::{ControlReadError, Discovery, STATUS_TIMEOUT, discovery, read_http_reply};
use serde::Deserialize;
use serde_json::Value;
use std::time::{Duration, Instant};

const PATH: &str = "/meetings/active/levels";
const LEVELS_LIMIT: usize = 16 * 1024;
const REQUIRED: &str = "id microphoneRms systemRms levelAgeMs soundAgeMs stale muted warning";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LevelWarning {
    DigitalSilence,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LevelsSnapshot {
    #[serde(rename = "id")]
    pub recording_id: String,
    pub microphone_rms: f32,
    pub system_rms: f32,
    pub level_age_ms: Option<u64>,
    pub sound_age_ms: Option<u64>,
    pub stale: bool,
    pub muted: bool,
    pub warning: Option<LevelWarning>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LevelsRead {
    Idle,
    Unavailable,
    Snapshot(LevelsSnapshot),
}

#[derive(Default)]
pub struct MeetingLevelsReader {
    expected_id: Option<String>,
    snapshot: Option<LevelsSnapshot>,
}

impl MeetingLevelsReader {
    pub fn snapshot(&self) -> Option<&LevelsSnapshot> {
        self.snapshot.as_ref()
    }
    pub fn read(&mut self, recording_id: Option<&str>) -> super::Result<LevelsRead> {
        let Some(expected) = self.prepare(recording_id) else {
            return Ok(self.publish(LevelsRead::Idle));
        };
        let endpoint = discovery()?;
        self.read_prepared(&endpoint, &expected, STATUS_TIMEOUT)
    }
    pub(crate) fn read_at(
        &mut self,
        endpoint: &Discovery,
        recording_id: Option<&str>,
        timeout: Duration,
    ) -> super::Result<LevelsRead> {
        let Some(expected) = self.prepare(recording_id) else {
            return Ok(self.publish(LevelsRead::Idle));
        };
        self.read_prepared(endpoint, &expected, timeout)
    }
    fn prepare(&mut self, recording_id: Option<&str>) -> Option<String> {
        let requested = recording_id.filter(|id| physical_id(id));
        if self.expected_id.as_deref() != requested {
            self.expected_id = requested.map(str::to_owned);
            self.snapshot = None;
        }
        self.expected_id.clone()
    }
    fn read_prepared(
        &mut self,
        endpoint: &Discovery,
        expected: &str,
        timeout: Duration,
    ) -> super::Result<LevelsRead> {
        let observed_at = Instant::now();
        self.snapshot = None;
        let read = read_http_reply(
            "GET",
            PATH,
            b"",
            endpoint,
            observed_at + timeout,
            LEVELS_LIMIT,
            true,
        )
        .map_err(super::HexError::from)
        .and_then(|reply| classify(reply, expected))?;
        Ok(self.publish(read))
    }

    fn publish(&mut self, read: LevelsRead) -> LevelsRead {
        self.snapshot = match &read {
            LevelsRead::Snapshot(snapshot) => Some(snapshot.clone()),
            _ => None,
        };
        read
    }
}

fn classify(reply: super::HttpReply, expected: &str) -> super::Result<LevelsRead> {
    match reply.status {
        200 => Ok(serde_json::from_slice::<Value>(&reply.body)
            .ok()
            .and_then(|value| snapshot(value, expected))
            .map_or(LevelsRead::Unavailable, LevelsRead::Snapshot)),
        404 => {
            let idle = serde_json::from_slice::<Value>(&reply.body)
                .is_ok_and(|value| value["code"] == "not-recording");
            Ok(if idle {
                LevelsRead::Idle
            } else {
                LevelsRead::Unavailable
            })
        }
        status => Err(ControlReadError::Http(status).into()),
    }
}
fn snapshot(value: Value, expected: &str) -> Option<LevelsSnapshot> {
    let object = value.as_object()?;
    if !REQUIRED
        .split_whitespace()
        .all(|key| object.contains_key(key))
    {
        return None;
    }
    let mut snapshot: LevelsSnapshot = serde_json::from_value(value).ok()?;
    if !physical_id(&snapshot.recording_id)
        || snapshot.recording_id != expected
        || snapshot.stale
        || !valid_rms(snapshot.microphone_rms)
        || !valid_rms(snapshot.system_rms)
    {
        return None;
    }
    Some(snapshot)
}
fn physical_id(id: &str) -> bool {
    !id.is_empty()
        && id.bytes().any(|byte| byte.is_ascii_digit())
        && id.bytes().all(|byte| byte.is_ascii_digit() || byte == b'-')
}
fn valid_rms(value: f32) -> bool {
    value.is_finite() && (0.0..=1.0).contains(&value)
}
