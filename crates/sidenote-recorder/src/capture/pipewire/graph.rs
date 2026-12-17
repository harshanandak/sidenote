//! One-shot `pw-dump` reads of PipeWire's graph, and the microphones it lists.
//! Split from `pipewire.rs` so Hex changes there land without Sidenote's code in the way.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{OwnedChild, is_sidenote_node_name};
use crate::RecorderError;

/// How long one `pw-dump` may take before it is ended and tried again later.
const DUMP_TIMEOUT: Duration = Duration::from_secs(2);

/// Runs one-shot `pw-dump` and parses its object array.
pub(super) fn dump_graph() -> Result<Vec<Value>, String> {
    let output = bounded_output(Command::new("pw-dump").arg("--no-colors"), DUMP_TIMEOUT)
        .map_err(|error| format!("pw-dump {error}"))?;
    serde_json::from_slice(&output).map_err(|error| format!("bad pw-dump JSON: {error}"))
}

/// What `command` prints, ending it if it runs past `limit`.
fn bounded_output(command: &mut Command, limit: Duration) -> Result<Vec<u8>, String> {
    let deadline = Instant::now() + limit;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map(OwnedChild)
        .map_err(|error| format!("could not run: {error}"))?;
    let mut stdout = child.0.stdout.take().ok_or("has no output")?;
    let (sender, output) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = sender.send(stdout.read_to_end(&mut bytes).map(|_| bytes));
    });
    let output = output
        .recv_timeout(limit)
        .map_err(|_| "did not answer in time")?
        .map_err(|error| format!("could not be read: {error}"))?;
    loop {
        match child.0.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(output),
            Ok(Some(status)) => return Err(format!("exited with {status}")),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            Ok(None) => return Err("did not exit in time".to_owned()),
            Err(error) => return Err(format!("could not be waited for: {error}")),
        }
    }
}

/// The microphones PipeWire lists, as `(id, name)` pairs.
pub fn microphone_devices() -> Result<Vec<(String, String)>, RecorderError> {
    let graph = dump_graph().map_err(RecorderError::Device)?;
    Ok(parse_microphone_devices(&graph))
}

/// Parses microphone nodes from one `pw-dump` JSON array as `(id, name)`.
/// The id is the node name: the choice is saved, and PipeWire hands out new
/// object serials every time it starts.
fn parse_microphone_devices(objects: &[Value]) -> Vec<(String, String)> {
    let mut devices = Vec::new();
    for object in objects {
        if object.get("type").and_then(Value::as_str) != Some("PipeWire:Interface:Node") {
            continue;
        }
        let Some(info) = object.get("info").filter(|info| !info.is_null()) else {
            continue;
        };
        let Some(props) = info.get("props") else {
            continue;
        };
        let class = props.get("media.class").and_then(Value::as_str);
        if class != Some("Audio/Source") && class != Some("Audio/Source/Virtual") {
            continue;
        }
        let Some(id) = string_prop(props, "node.name").filter(|name| !is_sidenote_node_name(name))
        else {
            continue;
        };
        let name = string_prop(props, "node.description")
            .or_else(|| string_prop(props, "node.nick"))
            .unwrap_or_else(|| id.clone());
        devices.push((id, name));
    }
    devices.sort_by_key(|device| device.1.to_lowercase());
    devices.dedup();
    devices
}

pub(super) fn string_prop(props: &Value, key: &str) -> Option<String> {
    props.get(key).and_then(Value::as_str).map(str::to_owned)
}

pub(super) fn number_prop(props: &Value, key: &str) -> Option<u64> {
    props.get(key).and_then(|number| {
        number
            .as_u64()
            .or_else(|| number.as_str().and_then(|number| number.parse().ok()))
    })
}

/// A background one-shot `pw-dump`. Running it off the capture thread keeps a
/// slow sound-server query from blocking `recv` noticeably.
pub(super) struct GraphProbe {
    pub(super) result: Option<Receiver<Result<Vec<Value>, String>>>,
}

impl GraphProbe {
    pub(super) fn start(&mut self) {
        if self.result.is_some() {
            return;
        }
        let (sender, result) = mpsc::channel();
        thread::spawn(move || {
            let _ = sender.send(dump_graph());
        });
        self.result = Some(result);
    }

    pub(super) fn take(&mut self) -> Option<Result<Vec<Value>, String>> {
        match self.result.as_ref()?.try_recv() {
            Ok(result) => {
                self.result = None;
                Some(result)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.result = None;
                Some(Err("the pw-dump probe ended before answering".to_owned()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(id: u64, props: Value) -> Value {
        json!({"id": id, "type": "PipeWire:Interface:Node", "info": {"state": "running", "props": props}})
    }

    #[test]
    fn microphone_ids_are_node_names_that_survive_a_restart() {
        let graph = [
            node(
                1,
                json!({"media.class": "Audio/Source", "object.serial": 55,
                       "node.name": "alsa_input.usb", "node.description": "USB Microphone"}),
            ),
            node(
                2,
                json!({"media.class": "Stream/Output/Audio", "object.serial": 56,
                       "node.name": "playback"}),
            ),
        ];
        assert_eq!(
            parse_microphone_devices(&graph),
            vec![("alsa_input.usb".to_owned(), "USB Microphone".to_owned())]
        );
    }

    #[test]
    fn a_graph_query_that_hangs_is_ended() {
        let started = Instant::now();
        let limit = Duration::from_millis(100);
        assert!(bounded_output(Command::new("sleep").arg("30"), limit).is_err());
        assert!(started.elapsed() < Duration::from_secs(10));
        let printed = bounded_output(Command::new("echo").arg("[]"), DUMP_TIMEOUT);
        assert_eq!(printed.unwrap(), b"[]\n");
    }
}
