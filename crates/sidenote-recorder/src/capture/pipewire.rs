//! Linux audio capture through PipeWire's `pw-record` child processes.
//!
//! Adapted from Hex `src/meeting/linux.rs`, `src/linux/pipewire.rs`, and
//! `src/microphone_activity/linux.rs` (MIT); see ADR 0011. Sidenote links no
//! PipeWire library: `pw-record` writes raw mono `f32` to stdout, and
//! one-shot `pw-dump` answers the microphone and application lists.

mod graph;
mod microphone;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{OnceLock, mpsc::RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::audio_source::{SourceChoice, SourceEntry};
use super::mixer::{Lane, Mixer};
use super::{AudioSource, Packet, SourceEvent};
use crate::{ASR_SAMPLE_RATE, RecorderError, Source};

pub use graph::microphone_devices;
use graph::{GraphProbe, dump_graph, number_prop, string_prop};
pub use microphone::MicrophoneCapture;

const PW_RECORD: &str = "pw-record";
/// 100 ms of 16 kHz mono `f32`.
const READ_BYTES: usize = ASR_SAMPLE_RATE as usize / 10 * 4;
/// Messages buffered across every capture.
const QUEUE_CAPACITY: usize = 1_024;
/// How often an application capture re-reads PipeWire's graph.
const ROUTE_CHECK: Duration = Duration::from_secs(2);
/// How long a closed per-stream capture waits before it is tried again.
const RESTART_WAIT: Duration = Duration::from_millis(500);
/// How long starting one child may take before its owner reports failure.
const SPAWN_TIMEOUT: Duration = Duration::from_secs(3);
#[cfg(test)]
const INPUT_STREAM: &str = "Stream/Input/Audio";
const OUTPUT_STREAM: &str = "Stream/Output/Audio";
const SYSTEM_NODE: &str = "sidenote-recorder-system-audio";
const SYSTEM_DESCRIPTION: &str = "Sidenote recorder system audio";
const MICROPHONE_NODE: &str = "sidenote-recorder-microphone";

/// Whether `pw-record` is present. Linux capture needs only PipeWire's tools,
/// never a linked library.
pub fn pw_record_available() -> bool {
    find_executable(PW_RECORD).is_some()
}

/// The user-facing install message Linux capture availability reports.
pub fn missing_pw_record_message() -> String {
    "Install PipeWire's pw-record (the pipewire-audio or pipewire-bin package), then try again"
        .to_owned()
}

fn pw_record() -> Result<PathBuf, RecorderError> {
    find_executable(PW_RECORD)
        .ok_or_else(|| RecorderError::Unavailable(missing_pw_record_message()))
}

fn find_executable(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .chain(["/usr/bin".into(), "/bin".into()])
        .map(|directory| directory.join(name))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
}

/// Ends `command`'s process when the thread that spawned it dies.
///
/// Linux's `PR_SET_PDEATHSIG` follows the spawning thread, not the whole
/// process. Every `pw-record` therefore has to be spawned by its long-lived
/// reader thread below; spawning it on a short-lived open or reopen caller
/// would kill it as soon as that caller finished.
fn tied_to_thread(command: &mut Command) -> &mut Command {
    // SAFETY: `prctl` is async-signal-safe and touches only the child.
    unsafe {
        command.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        })
    }
}

/// The arguments that make `pw-record` speak raw `f32` on `-`: `--raw`
/// where PipeWire knows it, nothing where `-` is already raw.
fn raw_args(executable: &Path) -> &'static [&'static str] {
    static RAW: OnceLock<bool> = OnceLock::new();
    if *RAW.get_or_init(|| offers_raw(executable)) {
        &["--raw"]
    } else {
        &[]
    }
}

/// Whether `pw-cat --help` lists `--raw`. PipeWire through 1.2 treats `-` as
/// raw already; newer releases need the flag.
fn offers_raw(executable: &Path) -> bool {
    let help = Command::new(executable)
        .env("LC_ALL", "C")
        .arg("--help")
        .stdin(Stdio::null())
        .output();
    let Ok(help) = help else {
        return true;
    };
    if !help.status.success() {
        return true;
    }
    let stdout = String::from_utf8_lossy(&help.stdout);
    let stderr = String::from_utf8_lossy(&help.stderr);
    lists_raw(&stdout) || lists_raw(&stderr)
}

/// Whether a usage text lists `--raw`, as PipeWire 1.3.81's does.
fn lists_raw(help: &str) -> bool {
    help.contains("--raw")
}

/// One thing the system track records. `Default` is an untargeted monitor
/// that follows the default output; `Node` is one running output stream of a
/// chosen application.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Target {
    Default,
    Node(String),
}

/// One application playing through PipeWire now: its stable id, display name,
/// and the node targets its running output streams answer to.
#[derive(Clone, Debug, Eq, PartialEq)]
struct PlayingApplication {
    id: String,
    name: String,
    targets: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ProcessProps {
    pid: Option<i32>,
    binary: Option<String>,
    name: Option<String>,
    /// The Flatpak application, as the sound server found it.
    flatpak: Option<String>,
}

impl ProcessProps {
    fn from_props(props: &Value) -> Self {
        let text = |key: &str| props.get(key).and_then(Value::as_str).map(str::to_owned);
        Self {
            pid: props.get("application.process.id").and_then(|pid| {
                pid.as_i64()
                    .or_else(|| pid.as_str().and_then(|pid| pid.parse().ok()))
                    .and_then(|pid| i32::try_from(pid).ok())
            }),
            binary: text("application.process.binary"),
            name: text("application.name"),
            flatpak: text("pipewire.access.portal.app_id"),
        }
    }

    fn or(&self, other: &ProcessProps) -> ProcessProps {
        ProcessProps {
            pid: self.pid.or(other.pid),
            binary: self.binary.clone().or_else(|| other.binary.clone()),
            name: self.name.clone().or_else(|| other.name.clone()),
            flatpak: self.flatpak.clone().or_else(|| other.flatpak.clone()),
        }
    }

    /// The identity a choice is saved under: the Flatpak application, else
    /// the executable's path, so programs that share a name stay apart. The
    /// pid comes from the program, and means another process outside a
    /// sandbox, so the path counts only when it ends in the binary's name.
    /// `name:` marks a program known by its name alone.
    fn app_id(&self, exe_of: impl Fn(i32) -> Option<String>) -> Option<String> {
        if let Some(flatpak) = &self.flatpak {
            return Some(format!("flatpak:{flatpak}"));
        }
        let name = self.binary.as_ref().or(self.name.as_ref())?;
        let path = self.pid.and_then(exe_of).filter(|path| {
            path.rsplit_once('/')
                .is_some_and(|(_, file)| file == name.as_str())
        });
        Some(path.map_or_else(|| format!("name:{name}"), |path| without_versions(&path)))
    }
}

/// `path` with what changes between updates and starts of one app replaced:
/// folders that are only a version, as in `/snap/spotify/75`, and the random
/// end of an AppImage's mount folder.
fn without_versions(path: &str) -> String {
    let Some((folder, file)) = path.rsplit_once('/') else {
        return path.to_owned();
    };
    let part = |part: &str| {
        let version = part.contains(|c: char| c.is_ascii_digit())
            && part.chars().all(|c| c.is_ascii_digit() || c == '.');
        if version {
            return "*".to_owned();
        }
        match part.char_indices().rev().nth(5) {
            Some((end, _)) if part.starts_with(".mount_") => format!("{}*", &part[..end]),
            _ => part.to_owned(),
        }
    };
    let folder = folder.split('/').map(part).collect::<Vec<_>>().join("/");
    format!("{folder}/{file}")
}

/// The path of the program `pid` runs, also after an update replaced it.
fn exe_path(pid: i32) -> Option<String> {
    let path = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let path = path.to_str()?;
    Some(path.strip_suffix(" (deleted)").unwrap_or(path).to_owned())
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Node {
    output: bool,
    running: bool,
    client: Option<u64>,
    node_name: Option<String>,
    serial: Option<String>,
    process: ProcessProps,
}

/// Parses the playing applications from one `pw-dump` JSON array. This is a
/// pure function so its graph edge cases are tested without PipeWire.
fn parse_playing_applications(
    objects: &[Value],
    own_pid: i32,
    exe_of: impl Fn(i32) -> Option<String>,
) -> Vec<PlayingApplication> {
    let mut nodes = HashMap::new();
    let mut clients = HashMap::new();
    for object in objects {
        let Some(id) = object.get("id").and_then(Value::as_u64) else {
            continue;
        };
        let Some(info) = object.get("info").filter(|info| !info.is_null()) else {
            continue;
        };
        let props = info.get("props").cloned().unwrap_or(Value::Null);
        match object.get("type").and_then(Value::as_str) {
            Some("PipeWire:Interface:Node") => {
                let class = props.get("media.class").and_then(Value::as_str);
                nodes.insert(
                    id,
                    Node {
                        output: class == Some(OUTPUT_STREAM),
                        running: info.get("state").and_then(Value::as_str) == Some("running"),
                        client: number_prop(&props, "client.id"),
                        node_name: string_prop(&props, "node.name"),
                        serial: number_prop(&props, "object.serial")
                            .map(|serial| serial.to_string())
                            .or_else(|| string_prop(&props, "object.serial")),
                        process: ProcessProps::from_props(&props),
                    },
                );
            }
            Some("PipeWire:Interface:Client") => {
                clients.insert(id, ProcessProps::from_props(&props));
            }
            _ => {}
        }
    }

    let mut applications: BTreeMap<String, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
    for (node_id, node) in &nodes {
        if !node.output || !node.running {
            continue;
        }
        let client = node
            .client
            .and_then(|client| clients.get(&client))
            .cloned()
            .unwrap_or_default();
        let process = node.process.or(&client);
        if is_sidenote_output(&process, node.node_name.as_deref(), own_pid, parent_pid) {
            continue;
        }
        let Some(id) = process.app_id(&exe_of) else {
            continue;
        };
        let target = node.serial.clone().unwrap_or_else(|| node_id.to_string());
        let (names, targets) = applications.entry(id).or_default();
        targets.insert(target);
        names.extend(process.name);
    }
    let mut applications: Vec<PlayingApplication> = applications
        .into_iter()
        .map(|(id, (names, targets))| {
            let file = id.rsplit(['/', ':']).next().unwrap_or(&id);
            let name = names.into_iter().next().unwrap_or_else(|| file.to_owned());
            PlayingApplication {
                id,
                name,
                targets: targets.into_iter().collect(),
            }
        })
        .collect();
    applications.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.id.cmp(&right.id))
    });
    applications
}

/// Whether `name` is exactly one of Sidenote's PipeWire node names, or one
/// numbered system monitor derived from it.
fn is_sidenote_node_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    if name == "sidenote" || name == MICROPHONE_NODE || name == SYSTEM_NODE {
        return true;
    }
    name.strip_prefix(SYSTEM_NODE)
        .and_then(|rest| rest.strip_prefix('-'))
        .is_some_and(|index| !index.is_empty() && index.bytes().all(|byte| byte.is_ascii_digit()))
}

fn is_sidenote_output(
    process: &ProcessProps,
    node_name: Option<&str>,
    own_pid: i32,
    parent_of: impl Fn(i32) -> Option<i32>,
) -> bool {
    if process.pid == Some(own_pid) {
        return true;
    }
    if process
        .pid
        .is_some_and(|pid| parent_of(pid) == Some(own_pid))
    {
        return true;
    }
    node_name.is_some_and(is_sidenote_node_name)
}

/// The parent pid of the running process `pid`, from `/proc`.
fn parent_pid(pid: i32) -> Option<i32> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status
        .lines()
        .find_map(|line| line.strip_prefix("PPid:"))
        .and_then(|parent| parent.trim().parse().ok())
}

/// The applications with a running output stream now.
pub fn playing_apps() -> Vec<SourceEntry> {
    let Ok(graph) = dump_graph() else {
        return Vec::new();
    };
    parse_playing_applications(&graph, std::process::id() as i32, exe_path)
        .into_iter()
        .map(|app| SourceEntry {
            id: app.id,
            name: app.name,
        })
        .collect()
}

/// The node targets one application is playing through now, or `None` when
/// the graph cannot be read. An unreadable graph keeps running captures.
fn app_targets(id: &str) -> Option<Vec<Target>> {
    let graph = dump_graph().ok()?;
    let applications = parse_playing_applications(&graph, std::process::id() as i32, exe_path);
    Some(
        applications
            .iter()
            .find(|app| app.id == id)
            .map(|app| app.targets.iter().cloned().map(Target::Node).collect())
            .unwrap_or_default(),
    )
}

/// What one capture sends: its 16 kHz audio as `slot`, or that it ended.
/// `read_at` is when the audio was read, so time spent queued behind a busy
/// capture thread is not mistaken for missing audio.
enum CaptureEvent {
    Audio {
        slot: usize,
        generation: u64,
        samples: Vec<f32>,
        read_at: Instant,
    },
    Closed {
        slot: usize,
        generation: u64,
    },
}

fn next_generation() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// One running child process, ended on drop.
///
/// A `pw-record`'s reader thread is not joined: with a full queue the reader waits for
/// the capture owner, which is the thread dropping this. It ends by itself
/// once the child is gone and the queue is drained or dropped.
struct OwnedChild(Child);

impl Drop for OwnedChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The stream properties that capture `target` as capture `index`. A targeted
/// capture must not fall back to the default output: that would silently
/// widen an app choice to all audio.
fn system_properties(target: &Target, index: usize) -> String {
    let node = match target {
        Target::Node(_) => format!("{SYSTEM_NODE}-{index}"),
        Target::Default => SYSTEM_NODE.to_owned(),
    };
    let capture_sink = match target {
        Target::Node(_) => "",
        Target::Default => " stream.capture.sink = true",
    };
    let mut properties =
        format!("{{{capture_sink} node.name = {node} node.description = \"{SYSTEM_DESCRIPTION}\"");
    if let Target::Node(target) = target {
        properties.push_str(" node.dont-fallback = true node.dont-reconnect = true");
        properties.push_str(&format!(" target.object = \"{target}\""));
    }
    properties.push_str(" }");
    properties
}

/// Starts one `pw-record` from a thread that stays alive reading that child.
/// The child handle is sent back to the capture owner; the spawning thread
/// remains blocked on stdout until the child ends or is killed, satisfying
/// PR_SET_PDEATHSIG's spawning-thread lifetime rule.
fn spawn_capture(
    executable: &Path,
    properties: String,
    slot: usize,
    generation: u64,
    sender: SyncSender<CaptureEvent>,
) -> Result<OwnedChild, String> {
    let (ready, spawned) = mpsc::channel();
    let executable = executable.to_owned();
    thread::Builder::new()
        .name("sidenote-pw-record".into())
        .spawn(move || {
            spawn_and_read(&executable, properties, slot, generation, sender, ready);
        })
        .map_err(|error| format!("could not start the pw-record reader: {error}"))?;
    match spawned.recv_timeout(SPAWN_TIMEOUT) {
        Ok(started) => started,
        Err(_) => Err("pw-record did not start in time".to_owned()),
    }
}

fn spawn_and_read(
    executable: &Path,
    properties: String,
    slot: usize,
    generation: u64,
    sender: SyncSender<CaptureEvent>,
    ready: mpsc::Sender<Result<OwnedChild, String>>,
) {
    let rate = ASR_SAMPLE_RATE.to_string();
    let mut command = Command::new(executable);
    command
        .args(raw_args(executable))
        .args([
            "--rate",
            rate.as_str(),
            "--channels",
            "1",
            "--format",
            "f32",
            "--media-category",
            "Capture",
            "-P",
            properties.as_str(),
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    tied_to_thread(&mut command);
    let mut child = match command.spawn() {
        Ok(child) => OwnedChild(child),
        Err(error) => {
            let _ = ready.send(Err(format!("could not start pw-record: {error}")));
            return;
        }
    };
    let Some(stdout) = child.0.stdout.take() else {
        let _ = ready.send(Err("pw-record has no output".to_owned()));
        return;
    };
    if ready.send(Ok(child)).is_ok() {
        read_capture(stdout, slot, generation, sender);
    }
}

/// The audio in raw little-endian `f32` bytes, and whether it ran to their end.
///
/// `pw-record` prints its errors ("stream node 66 error: target not found") to
/// the same stdout as the audio. Text read as `f32` starts at about 1e22, so
/// the first value far above full scale ends the audio.
fn audio_samples(bytes: &[u8]) -> (Vec<f32>, bool) {
    const NOT_AUDIO: f32 = 1_000.0;
    let words = bytes.as_chunks::<4>().0;
    let samples = words
        .iter()
        .map(|word| f32::from_le_bytes(*word))
        .take_while(|sample| sample.abs() < NOT_AUDIO)
        .collect::<Vec<_>>();
    let complete = samples.len() == words.len();
    (samples, complete)
}

/// Reads one capture's audio until it ends.
fn read_capture(
    mut stdout: ChildStdout,
    slot: usize,
    generation: u64,
    sender: SyncSender<CaptureEvent>,
) {
    let mut bytes = vec![0_u8; READ_BYTES];
    let mut carry = Vec::<u8>::new();
    loop {
        let read = match stdout.read(&mut bytes) {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        carry.extend_from_slice(&bytes[..read]);
        let whole = carry.len() / 4 * 4;
        let (samples, complete) = audio_samples(&carry[..whole]);
        carry.drain(..whole);
        if !samples.is_empty()
            && sender
                .send(CaptureEvent::Audio {
                    slot,
                    generation,
                    samples,
                    read_at: Instant::now(),
                })
                .is_err()
        {
            return;
        }
        if !complete {
            break;
        }
    }
    let _ = sender.send(CaptureEvent::Closed { slot, generation });
}

struct OutputSlot {
    target: Option<Target>,
    capture: Option<OwnedChild>,
    generation: u64,
    retry_at: Option<Instant>,
    /// Audio not mixed yet. It outlives `capture`, so a stream that ends
    /// still has its last audio recorded.
    pending: Lane,
}

impl OutputSlot {
    fn current(&self, generation: u64) -> bool {
        self.capture.is_some() && self.generation == generation
    }

    fn close(&mut self) {
        self.capture = None;
        self.retry_at = Some(Instant::now() + RESTART_WAIT);
    }
}

/// Linux system-audio capture. `All` is one untargeted `pw-record` with
/// `stream.capture.sink`, following the default output. `App` follows that
/// app's running output stream nodes in place and mixes them; an absent app
/// yields `Timeout`, never all audio.
pub struct SystemCapture {
    choice: SourceChoice,
    executable: PathBuf,
    outputs: Vec<OutputSlot>,
    sender: SyncSender<CaptureEvent>,
    events: Receiver<CaptureEvent>,
    clock: Instant,
    mixer: Mixer,
    route_checked: Instant,
    graph: GraphProbe,
    failure: Option<String>,
    stopped: bool,
    failed: bool,
}

impl SystemCapture {
    /// Opens system audio for `choice`.
    pub fn open(choice: SourceChoice, clock: Instant) -> Result<Self, RecorderError> {
        if choice.app_id().is_some_and(|id| !id.contains(['/', ':'])) {
            return Err(RecorderError::Unavailable(
                "choose the app to record again in Settings".to_owned(),
            ));
        }
        let executable = pw_record()?;
        let (sender, events) = mpsc::sync_channel(QUEUE_CAPACITY);
        let mut source = Self {
            choice,
            executable,
            outputs: Vec::new(),
            sender,
            events,
            clock,
            mixer: Mixer::new(clock),
            route_checked: Instant::now(),
            graph: GraphProbe { result: None },
            failure: None,
            stopped: false,
            failed: false,
        };
        match source.choice.clone() {
            SourceChoice::All => {
                source
                    .open_target(Target::Default, 0)
                    .map_err(RecorderError::Device)?;
            }
            SourceChoice::App { id, .. } => {
                if let Some(targets) = app_targets(&id) {
                    for target in targets {
                        let index = source.outputs.len();
                        let _ = source.open_target(target, index);
                    }
                }
            }
        }
        Ok(source)
    }

    /// Spawns `target` in a new slot at `index`.
    fn open_target(&mut self, target: Target, index: usize) -> Result<(), String> {
        let generation = next_generation();
        let spawned = spawn_capture(
            &self.executable,
            system_properties(&target, index),
            index,
            generation,
            self.sender.clone(),
        );
        let (capture, error) = match spawned {
            Ok(capture) => (Some(capture), None),
            Err(error) => (None, Some(error)),
        };
        let mut output = OutputSlot {
            target: Some(target),
            capture,
            generation,
            retry_at: error.as_ref().map(|_| Instant::now() + RESTART_WAIT),
            pending: Lane::default(),
        };
        if index == self.outputs.len() {
            self.outputs.push(output);
        } else if let Some(slot) = self.outputs.get_mut(index) {
            output.pending = std::mem::take(&mut slot.pending);
            *slot = output;
        }
        match error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn fail(&mut self, message: String) -> SourceEvent {
        self.stop_captures();
        self.failed = true;
        SourceEvent::Failed(message)
    }

    fn stop_captures(&mut self) {
        for output in &mut self.outputs {
            output.capture = None;
        }
        self.outputs.clear();
    }

    /// Applies one capture event. Stale generations belong to a replaced
    /// child and are ignored.
    fn take(&mut self, event: CaptureEvent) {
        match event {
            CaptureEvent::Audio {
                slot,
                generation,
                samples,
                read_at,
            } => {
                if let Some(output) = self.outputs.get_mut(slot)
                    && output.current(generation)
                {
                    if self.choice.is_all() {
                        output.pending.append(&samples);
                    } else {
                        self.mixer.place(&mut output.pending, read_at, &samples);
                    }
                }
            }
            CaptureEvent::Closed { slot, generation } => {
                let mut closed = false;
                if let Some(output) = self.outputs.get_mut(slot)
                    && output.current(generation)
                {
                    output.close();
                    closed = true;
                }
                if closed && self.choice.is_all() {
                    self.failure = Some("the default output monitor ended".to_owned());
                }
            }
        }
    }

    /// Starts closed per-app captures whose target is still present.
    fn restart_closed(&mut self) {
        let now = Instant::now();
        for index in 0..self.outputs.len() {
            let due = self.outputs[index].capture.is_none()
                && self.outputs[index]
                    .retry_at
                    .is_some_and(|retry| retry <= now);
            if !due {
                continue;
            }
            if let Some(target) = self.outputs[index].target.clone() {
                let _ = self.open_target(target, index);
            }
        }
    }

    /// Follows an application's stream nodes in place: captures for nodes
    /// that appeared start, captures whose node went away stop, and every
    /// other capture keeps recording.
    fn reconcile(&mut self, targets: Vec<Target>) {
        let open = self
            .outputs
            .iter()
            .map(|output| output.target.clone())
            .collect::<Vec<_>>();
        for (index, target) in open.iter().enumerate() {
            if target
                .as_ref()
                .is_some_and(|target| !targets.contains(target))
                && let Some(output) = self.outputs.get_mut(index)
            {
                output.target = None;
                output.capture = None;
                output.retry_at = None;
            }
        }
        for target in targets {
            if open.iter().flatten().any(|open| open == &target) {
                continue;
            }
            let index = self
                .outputs
                .iter()
                .position(|output| output.target.is_none() && output.capture.is_none())
                .unwrap_or(self.outputs.len());
            let _ = self.open_target(target, index);
        }
    }

    /// The audio that is ready, or `all` of it, and when its capture
    /// finished on the shared clock. An application's streams are mixed by
    /// capture time, and with none running there is nothing to wait for. All
    /// computer audio is one stream, which goes out as it came.
    fn mix(&mut self, all: bool) -> Option<(Vec<f32>, u64)> {
        if self.choice.is_all() {
            let samples = self.outputs.first_mut()?.pending.take();
            let now = u64::try_from(self.clock.elapsed().as_micros()).unwrap_or(u64::MAX);
            return (!samples.is_empty()).then_some((samples, now));
        }
        let running = self.outputs.iter().any(|output| output.capture.is_some());
        let mut pending = self
            .outputs
            .iter_mut()
            .filter(|output| output.capture.is_some() || !output.pending.is_empty())
            .map(|output| &mut output.pending)
            .collect::<Vec<_>>();
        let mixed = if all || !running {
            self.mixer.flush(&mut pending)
        } else {
            self.mixer.mix(&mut pending, Instant::now())
        };
        mixed.map(|mixed| (mixed.samples, mixed.finished_us))
    }

    /// Runs the nonblocking application-graph check.
    fn check_app_graph(&mut self) {
        let SourceChoice::App { id, .. } = &self.choice else {
            return;
        };
        if let Some(result) = self.graph.take()
            && let Ok(objects) = result
        {
            let applications =
                parse_playing_applications(&objects, std::process::id() as i32, exe_path);
            let targets = applications
                .iter()
                .find(|app| app.id == *id)
                .map(|app| app.targets.iter().cloned().map(Target::Node).collect())
                .unwrap_or_default();
            self.reconcile(targets);
        }
        if self.route_checked.elapsed() >= ROUTE_CHECK {
            self.route_checked = Instant::now();
            self.graph.start();
        }
    }
    fn packet(samples: Vec<f32>, arrival_us: u64) -> Packet {
        Packet {
            source: Source::System,
            samples,
            sample_rate: ASR_SAMPLE_RATE,
            pts_us: None,
            arrival_us,
            resumed: false,
        }
    }
}

impl AudioSource for SystemCapture {
    fn source(&self) -> Source {
        Source::System
    }

    fn recv(&mut self, timeout: Duration) -> SourceEvent {
        if self.stopped || self.failed {
            return SourceEvent::Ended;
        }
        if let Some(error) = self.failure.take() {
            if let Some((samples, arrival_us)) = self.mix(true) {
                self.failure = Some(error);
                return SourceEvent::Packet(Self::packet(samples, arrival_us));
            }
            return self.fail(error);
        }
        match self.events.recv_timeout(timeout) {
            Ok(first) => {
                self.take(first);
                while let Ok(next) = self.events.try_recv() {
                    self.take(next);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return self.fail("the system audio capture disconnected".to_owned());
            }
        }
        self.check_app_graph();
        let mixed = self.mix(timeout.is_zero());
        self.restart_closed();
        if let Some((samples, arrival_us)) = mixed {
            return SourceEvent::Packet(Self::packet(samples, arrival_us));
        }
        match self.failure.take() {
            Some(error) => self.fail(error),
            None => SourceEvent::Timeout,
        }
    }

    fn stop(&mut self) {
        self.stopped = true;
        self.stop_captures();
    }

    fn drain_pending(&mut self) -> Vec<Packet> {
        let mut out = Vec::new();
        while let Some((samples, arrival_us)) = self.mix(true) {
            out.push(Self::packet(samples, arrival_us));
        }
        out
    }
}

impl Drop for SystemCapture {
    fn drop(&mut self) {
        self.stop_captures();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(id: u64, state: &str, props: Value) -> Value {
        json!({"id": id, "type": "PipeWire:Interface:Node", "info": {"state": state, "props": props}})
    }

    /// The exact `pw-cat --help` output shape of PipeWire 1.0.5: `-` is raw
    /// pipe I/O and `--raw` does not exist.
    const USAGE_1_0_5: &str = r#"pw-cat [options] [<file>|-]
  -h, --help                            Show this help
      --version                         Show version
  -v, --verbose                         Enable verbose operations

  -R, --remote                          Remote daemon name
      --media-type                      Set media type (default Audio)
      --media-category                  Set media category (default Playback)
      --media-role                      Set media role (default Music)
      --target                          Set node target serial or name (default auto)
      --latency                         Set node latency (default 100ms)
  -P  --properties                      Set node properties

      --rate                            Sample rate (req. for rec) (default 48000)
      --channels                        Number of channels (req. for rec) (default 2)
      --format                          Sample format (ulaw|alaw|u8|s8|s16|s32|f32|f64) (req. for rec) (default s16)
      --volume                          Stream volume 0-1.0 (default 1.000)
  -q  --quality                         Resampler quality (0 - 15) (default 4)

  -p, --playback                        Playback mode
  -r, --record                          Recording mode
"#;

    /// The same from PipeWire 1.4.0, whose `show_usage` adds `--raw`.
    const USAGE_1_4_0: &str = r#"pw-cat [options] [<file>|-]
  -h, --help                            Show this help
      --version                         Show version
  -v, --verbose                         Enable verbose operations

  -R, --remote                          Remote daemon name
      --media-type                      Set media type (default Audio)
      --media-category                  Set media category (default Playback)
      --media-role                      Set media role (default Music)
      --target                          Set node target serial or name (default auto)
      --latency                         Set node latency (default 100ms)
  -P  --properties                      Set node properties

      --rate                            Sample rate (req. for rec) (default 48000)
      --channels                        Number of channels (req. for rec) (default 2)
      --format                          Sample format (ulaw|alaw|u8|s8|s16|s32|f32|f64) (req. for rec) (default s16)
      --volume                          Stream volume 0-1.0 (default 1.000)
  -q  --quality                         Resampler quality (0 - 15) (default 4)
  -a, --raw                             RAW mode

  -p, --playback                        Playback mode
  -r, --record                          Recording mode
"#;

    #[test]
    fn raw_is_passed_only_to_pipewire_that_lists_it() {
        assert!(!lists_raw(USAGE_1_0_5));
        assert!(lists_raw(USAGE_1_4_0));
    }

    #[test]
    fn playing_applications_group_running_output_streams_by_binary() {
        let graph = [
            node(
                10,
                "running",
                json!({"media.class": OUTPUT_STREAM, "object.serial": 101,
                       "application.process.binary": "firefox", "application.name": "Firefox"}),
            ),
            node(
                11,
                "running",
                json!({"media.class": OUTPUT_STREAM, "object.serial": 102,
                       "application.process.binary": "firefox", "application.name": "Firefox"}),
            ),
            node(
                12,
                "idle",
                json!({"media.class": OUTPUT_STREAM, "object.serial": 103,
                       "application.process.binary": "firefox"}),
            ),
            node(
                13,
                "running",
                json!({"media.class": INPUT_STREAM, "object.serial": 104,
                       "application.process.binary": "zoom"}),
            ),
        ];
        let apps = parse_playing_applications(&graph, 999, |_| None);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].id, "name:firefox");
        assert_eq!(apps[0].name, "Firefox");
        assert_eq!(apps[0].targets, vec!["101", "102"]);
    }

    #[test]
    fn programs_that_share_a_name_are_different_applications() {
        let stream = |pid: i32, binary: &str| {
            node(
                pid as u64,
                "running",
                json!({"media.class": OUTPUT_STREAM, "object.serial": pid,
                       "application.process.binary": binary, "application.process.id": pid}),
            )
        };
        let mut sandboxed = stream(24, "player");
        sandboxed["info"]["props"]["pipewire.access.portal.app_id"] = json!("org.example.Player");
        let graph = [
            stream(20, "player"),
            stream(21, "player"),
            stream(22, "player"),
            stream(23, "player"),
            sandboxed,
        ];
        let exe_of = |pid| {
            let path = match pid {
                20 | 24 => "/usr/bin/player",
                21 => "/opt/other/player",
                22 => "/opt/other/unrelated",
                _ => return None,
            };
            Some(path.to_owned())
        };
        let apps = parse_playing_applications(&graph, 999, exe_of);
        let found = apps
            .iter()
            .map(|app| (app.id.as_str(), app.targets.join(" ")))
            .collect::<BTreeMap<_, _>>();
        let expected = [
            ("/opt/other/player", "21"),
            ("/usr/bin/player", "20"),
            ("flatpak:org.example.Player", "24"),
            ("name:player", "22 23"),
        ];
        assert_eq!(found, expected.map(|(id, to)| (id, to.to_owned())).into());
    }

    #[test]
    fn an_updated_or_restarted_app_keeps_its_identity() {
        for (path, id) in [
            (
                "/snap/spotify/75/usr/bin/spotify",
                "/snap/spotify/*/usr/bin/spotify",
            ),
            ("/opt/zoom/6.2.1/zoom", "/opt/zoom/*/zoom"),
            (
                "/tmp/.mount_ObsidiAb12Cd/obsidian",
                "/tmp/.mount_Obsidi*/obsidian",
            ),
            ("/usr/lib/firefox/firefox", "/usr/lib/firefox/firefox"),
            ("/opt/app2/../app/app", "/opt/app2/../app/app"),
            ("/opt/tools/123", "/opt/tools/123"),
            ("/opt/tools/456", "/opt/tools/456"),
            ("/opt/tools/2.0/123", "/opt/tools/*/123"),
        ] {
            assert_eq!(without_versions(path), id);
        }
    }

    #[test]
    fn a_choice_saved_by_name_must_be_made_again() {
        let choice = SourceChoice::App {
            id: "firefox".into(),
            name: "Firefox".into(),
        };
        let opened = SystemCapture::open(choice, Instant::now());
        assert!(matches!(opened, Err(RecorderError::Unavailable(_))));
    }

    #[test]
    fn sidenotes_own_output_is_not_a_playing_application() {
        let own = std::process::id() as i32;
        let graph = [node(
            10,
            "running",
            json!({"media.class": OUTPUT_STREAM, "object.serial": 101,
                   "application.process.binary": "sidenote", "application.process.id": own,
                   "application.name": "Sidenote"}),
        )];
        assert!(parse_playing_applications(&graph, own, |_| None).is_empty());
    }

    #[test]
    fn client_props_complete_node_props() {
        let graph = [
            node(
                10,
                "running",
                json!({"media.class": OUTPUT_STREAM, "object.serial": "101", "client.id": 20}),
            ),
            json!({"id": 20, "type": "PipeWire:Interface:Client", "info": {"props": {
                "application.process.binary": "chrome", "application.name": "Chrome"
            }}}),
        ];
        let apps = parse_playing_applications(&graph, 999, |_| None);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].id, "name:chrome");
        assert_eq!(apps[0].targets, vec!["101"]);
    }

    #[test]
    fn stopping_with_a_full_queue_does_not_wait_for_the_reader() {
        let (sender, events) = mpsc::sync_channel(1);
        let mut child = Command::new("cat")
            .arg("/dev/zero")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let reader = thread::spawn(move || read_capture(stdout, 0, 1, sender));
        thread::sleep(Duration::from_millis(200));
        drop(OwnedChild(child));
        assert!(
            !reader.is_finished(),
            "the full queue still holds the reader"
        );
        drop(events);
        reader.join().unwrap();
    }

    fn audio(generation: u64, samples: usize, read_at: Instant) -> CaptureEvent {
        CaptureEvent::Audio {
            slot: 0,
            generation,
            samples: vec![0.25; samples],
            read_at,
        }
    }

    fn system_with_one_stream(choice: SourceChoice, clock: Instant) -> SystemCapture {
        let (sender, events) = mpsc::sync_channel(4);
        let child = Command::new("sleep").arg("60").spawn().unwrap();
        SystemCapture {
            choice,
            executable: PathBuf::new(),
            outputs: vec![OutputSlot {
                target: Some(Target::Node("77".into())),
                capture: Some(OwnedChild(child)),
                generation: 1,
                retry_at: None,
                pending: Lane::default(),
            }],
            sender,
            events,
            clock,
            mixer: Mixer::new(clock),
            route_checked: Instant::now(),
            graph: GraphProbe { result: None },
            failure: None,
            stopped: false,
            failed: false,
        }
    }

    fn app() -> SourceChoice {
        SourceChoice::App {
            id: "/usr/lib/firefox/firefox".into(),
            name: "Firefox".into(),
        }
    }

    fn received(system: &mut SystemCapture) -> usize {
        match system.recv(Duration::from_millis(1)) {
            SourceEvent::Packet(packet) => packet.samples.len(),
            event => panic!("expected the queued audio, got {event:?}"),
        }
    }

    #[test]
    fn audio_queued_before_a_system_stream_closes_is_kept() {
        for choice in [SourceChoice::All, app()] {
            let all = choice.is_all();
            let clock = Instant::now();
            let mut system = system_with_one_stream(choice, clock);
            system.sender.send(audio(1, 1_600, clock)).unwrap();
            let closed = CaptureEvent::Closed {
                slot: 0,
                generation: 1,
            };
            system.sender.send(closed).unwrap();
            assert_eq!(received(&mut system), 1_600);
            let next = system.recv(Duration::ZERO);
            assert_eq!(matches!(next, SourceEvent::Failed(_)), all);
        }
    }

    #[test]
    fn a_short_burst_is_kept_at_a_stop_and_when_audio_stops_arriving() {
        for wait in [Duration::ZERO, Duration::from_millis(1)] {
            let mut system = system_with_one_stream(app(), Instant::now());
            let pending = &mut system.outputs[0].pending;
            system.mixer.place(pending, Instant::now(), &[0.25; 640]);
            if !wait.is_zero() {
                thread::sleep(Duration::from_millis(300));
            }
            let SourceEvent::Packet(packet) = system.recv(wait) else {
                panic!("expected the burst");
            };
            assert_eq!(packet.samples.len(), 640);
        }
    }

    #[test]
    fn an_apps_resumed_stream_lands_when_it_was_captured() {
        let clock = Instant::now();
        let mut system = system_with_one_stream(app(), clock);
        for second in [1, 5] {
            let read_at = clock + Duration::from_secs(second);
            system.sender.send(audio(1, 1_600, read_at)).unwrap();
            let SourceEvent::Packet(packet) = system.recv(Duration::ZERO) else {
                panic!("expected the queued audio");
            };
            assert_eq!(packet.arrival_us, second * 1_000_000);
            assert_eq!(packet.samples.len(), 1_600);
        }
    }

    #[test]
    fn a_capture_nobody_claims_is_ended() {
        const WRITE_SCRIPT: &str = r#"printf '#!/bin/sh\n[ "$1" = --help ] && exit 0\necho $$ > %s\nexec sleep 30\n' "$2" > "$1" && chmod 755 "$1""#;
        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("pw-record");
        let pid_file = directory.path().join("pid");
        let written = Command::new("sh")
            .args(["-c", WRITE_SCRIPT, "sh"])
            .args([&script, &pid_file])
            .status()
            .unwrap();
        assert!(written.success());
        assert!(is_executable(&script) && !is_executable(directory.path()));
        let (ready, spawned) = mpsc::channel();
        let (sender, _events) = mpsc::sync_channel(1);
        thread::spawn(move || spawn_and_read(&script, String::new(), 0, 1, sender, ready));
        let deadline = Instant::now() + Duration::from_secs(10);
        let pid = loop {
            let text = std::fs::read_to_string(&pid_file).unwrap_or_default();
            if let Ok(pid) = text.trim().parse::<u32>() {
                break pid;
            }
            assert!(Instant::now() < deadline, "the capture never started");
            thread::sleep(Duration::from_millis(10));
        };
        thread::sleep(Duration::from_millis(100));
        drop(spawned);
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
    }

    #[test]
    fn audio_queued_before_an_apps_stream_goes_away_is_kept() {
        let clock = Instant::now();
        let mut system = system_with_one_stream(app(), clock);
        system.sender.send(audio(1, 1_600, clock)).unwrap();
        let (sender, graph) = mpsc::channel();
        sender.send(Ok(Vec::new())).unwrap();
        system.graph.result = Some(graph);
        assert_eq!(received(&mut system), 1_600);
        assert!(system.outputs[0].target.is_none());
    }

    #[test]
    fn an_error_pw_record_prints_is_not_decoded_as_audio() {
        let mut bytes = [0.25_f32, -1.5].map(f32::to_le_bytes).concat();
        assert_eq!(audio_samples(&bytes), (vec![0.25, -1.5], true));
        bytes.extend_from_slice(b"stream node 66 error: target not found\n");
        assert_eq!(audio_samples(&bytes), (vec![0.25, -1.5], false));
    }

    #[test]
    fn targeted_properties_do_not_fall_back_but_untargeted_ones_may() {
        let targeted = system_properties(&Target::Node("77".into()), 3);
        assert!(targeted.contains("target.object = \"77\""));
        assert!(targeted.contains("node.dont-fallback = true"));
        assert!(!targeted.contains("stream.capture.sink"));
        let untargeted = system_properties(&Target::Default, 0);
        assert!(untargeted.contains("stream.capture.sink = true"));
        assert!(!untargeted.contains("target.object"));
        assert!(!untargeted.contains("node.dont-fallback"));
    }
}
