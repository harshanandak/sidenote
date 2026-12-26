#![cfg(target_os = "linux")]
use sidenote_sync::tree_worker::{command, owner_unit, speech_command};
use std::{ffi::OsStr, fs, path::Path};

/// Everything the speech unit adds for the host name. Each part must appear exactly once.
const HOST_LINES: &str = "\
# The operator's own file, never replaced by an upgrade. No file or no name means loopback only.
Environment=SIDENOTE_SPEECH_HOST=
EnvironmentFile=-/etc/sidenote/speech-%i.env
";
const HOST_ARGUMENT: &str = " --setenv=SIDENOTE_SPEECH_HOST=${SIDENOTE_SPEECH_HOST}";

/// The speech unit without the host name and its own limits, so it can be compared whole.
fn normalized(speech: &str) -> String {
    let mut unit = speech.to_owned();
    for part in [HOST_LINES, HOST_ARGUMENT] {
        assert_eq!(unit.matches(part).count(), 1, "{part}");
        unit = unit.replace(part, "");
    }
    unit.replace("sidenote-speech", "sidenote-server")
        .replace("MemoryMax=1G --property", "MemoryMax=512M --property")
        .replace("TasksMax=64 --property", "TasksMax=32 --property")
        .replace(" --speech-worker", "")
}

#[test]
fn packaged_speech_unit_passes_the_host_name_and_keeps_its_hardening() {
    let speech = include_str!("../../../packaging/systemd/sidenote-speech@.service");
    let ordinary = include_str!("../../../packaging/systemd/sidenote-server@.service");
    assert_eq!(
        normalized(speech),
        ordinary.replace("unattended server", "speech server")
    );
    let start = speech
        .lines()
        .find_map(|line| line.strip_prefix("ExecStart="))
        .unwrap();
    let (launcher, worker) = start
        .split_once(" /usr/local/libexec/sidenote/sidenote ")
        .unwrap();
    assert!(launcher.contains(HOST_ARGUMENT));
    assert_eq!(
        worker,
        "--server --device-role server --speech-worker --data-dir /state --meetings-dir /meetings --peers-dir /peers"
    );
}

#[test]
fn packaged_speech_service_admits_only_speech() {
    let speech = include_str!("../../../packaging/systemd/sidenote-speech@.service");
    let ordinary = include_str!("../../../packaging/systemd/sidenote-server@.service");
    let property = |unit: &str, name: &str| -> String {
        let prefix = format!("--property={name}=");
        unit.split_whitespace()
            .find_map(|word| word.strip_prefix(&prefix))
            .unwrap()
            .to_owned()
    };
    assert_eq!(property(speech, "MemoryMax"), "1G");
    assert_eq!(property(speech, "TasksMax"), "64");
    assert_eq!(property(speech, "CPUQuota"), "100%%");
    // All hardening, mounts, environment removal and stop policy match the ordinary unit.
    assert_eq!(
        normalized(speech),
        ordinary.replace("unattended server", "speech server")
    );
    let (unit, group) = owner_unit().unwrap();
    assert_eq!(unit, "sidenote-speech-worker.service");
    let directory = Path::new("/sys/fs/cgroup").join(group.strip_prefix("/").unwrap());
    for (file, value) in [("memory.max", "1073741824"), ("pids.max", "64")] {
        assert_eq!(
            fs::read_to_string(directory.join(file)).unwrap().trim(),
            value
        );
    }
    let cpu = fs::read_to_string(directory.join("cpu.max")).unwrap();
    let values: Vec<u64> = cpu.split_whitespace().map(|v| v.parse().unwrap()).collect();
    assert_eq!(values.len(), 2);
    assert_eq!(values[0], values[1]);
    let speech = speech_command(OsStr::new("/bin/true")).unwrap();
    assert_eq!(speech.get_args().next(), Some(OsStr::new("--speech")));
    assert!(command(OsStr::new("/bin/true")).is_err());
}
