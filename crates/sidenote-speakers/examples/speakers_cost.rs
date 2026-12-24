//! Measures what the speaker voice model costs in a fresh process.
//!
//! Usage: `speakers_cost <model.onnx>`. Prints one line of JSON per stage and
//! exits with an error if the model does not load or an embedding is unusable.
//! The audio is generated; no recorded voice is involved.

use std::path::PathBuf;
use std::time::Instant;

use sidenote_speakers::CampPlus;

const SAMPLE_RATE: f32 = 16_000.0;
const WINDOW_SAMPLES: usize = 32_000;
const WINDOWS: usize = 200;

/// Process memory in bytes.
struct Memory {
    /// `PeakWorkingSetSize` on Windows, `VmHWM` on Linux.
    peak_resident: u64,
    /// `WorkingSetSize` on Windows, `VmRSS` on Linux.
    resident: u64,
    /// `PrivateUsage` (committed) on Windows, `RssAnon` (resident) on Linux.
    private: u64,
    /// `PeakPagefileUsage` on Windows; Linux keeps no such peak.
    peak_private: Option<u64>,
}

#[cfg(windows)]
fn memory() -> Result<Memory, String> {
    use std::ffi::c_void;

    /// Win32 `PROCESS_MEMORY_COUNTERS_EX`.
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut Counters, cb: u32) -> i32;
    }

    let cb = size_of::<Counters>() as u32;
    let mut counters = Counters {
        cb,
        ..Counters::default()
    };
    // SAFETY: the pseudo-handle is always valid, and `counters` is a writable PROCESS_MEMORY_COUNTERS_EX of `cb` bytes.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, cb) };
    if ok == 0 {
        return Err(format!(
            "could not read process memory: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(Memory {
        peak_resident: counters.peak_working_set_size as u64,
        resident: counters.working_set_size as u64,
        private: counters.private_usage as u64,
        peak_private: Some(counters.peak_pagefile_usage as u64),
    })
}

#[cfg(not(windows))]
fn memory() -> Result<Memory, String> {
    let status = std::fs::read_to_string("/proc/self/status")
        .map_err(|e| format!("could not read process memory: {e}"))?;
    let bytes = |field: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(field)?.strip_prefix(':'))
            .and_then(|value| value.trim().strip_suffix(" kB")?.parse::<u64>().ok())
            .map(|kib| kib * 1024)
            .ok_or_else(|| format!("/proc/self/status has no usable {field}"))
    };
    Ok(Memory {
        peak_resident: bytes("VmHWM")?,
        resident: bytes("VmRSS")?,
        private: bytes("RssAnon")?,
        peak_private: None,
    })
}

/// Prints one stage; `extra` is further JSON members, each starting with a comma.
fn report(stage: &str, memory: &Memory, before: &Memory, extra: &str) {
    let peak_private = memory
        .peak_private
        .map_or_else(|| "null".to_owned(), |bytes| bytes.to_string());
    println!(
        "{{\"stage\":\"{stage}\",\"os\":\"{}\",\"arch\":\"{}\",\"peak_resident_bytes\":{},\
         \"added_peak_resident_bytes\":{},\"resident_bytes\":{},\"private_bytes\":{},\
         \"peak_private_bytes\":{peak_private}{extra}}}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        memory.peak_resident,
        memory.peak_resident.saturating_sub(before.peak_resident),
        memory.resident,
        memory.private,
    );
}

/// Fills `samples` with a buzz and some noise that differ for every window.
fn synthesize(samples: &mut [f32], window: usize) {
    let pitch = 90.0 + window as f32;
    let mut noise = 0x9e37_79b9_u32 ^ (window as u32 + 1);
    for (i, sample) in samples.iter_mut().enumerate() {
        noise ^= noise << 13;
        noise ^= noise >> 17;
        noise ^= noise << 5;
        let phase = std::f32::consts::TAU * (pitch * i as f32 / SAMPLE_RATE).fract();
        let buzz = phase.sin() + 0.5 * (2.0 * phase).sin() + 0.25 * (5.0 * phase).sin();
        *sample = 0.1 * buzz + 0.02 * (noise as f32 / u32::MAX as f32 - 0.5);
    }
}

/// Embeds one window and returns the milliseconds it took.
fn embed(model: &CampPlus, samples: &[f32], window: usize) -> Result<f64, String> {
    let started = Instant::now();
    let embedding = model.embed(samples);
    let ms = started.elapsed().as_secs_f64() * 1_000.0;
    let embedding = embedding.ok_or_else(|| format!("window {window} gave no embedding"))?;
    if embedding.dim() == 0 || !embedding.as_slice().iter().all(|v| v.is_finite()) {
        return Err(format!(
            "window {window} gave an empty or non-finite embedding"
        ));
    }
    Ok(ms)
}

fn main() -> Result<(), String> {
    let path = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or("usage: speakers_cost <model.onnx>")?;
    let mut samples = vec![0.0_f32; WINDOW_SAMPLES];
    let mut times = Vec::with_capacity(WINDOWS);
    synthesize(&mut samples, 0);

    let before = memory()?;
    report("before_load", &before, &before, "");

    let started = Instant::now();
    let model = CampPlus::from_path(&path)?;
    let load_ms = started.elapsed().as_secs_f64() * 1_000.0;
    let extra = format!(",\"load_ms\":{load_ms:.3}");
    report("after_load", &memory()?, &before, &extra);

    times.push(embed(&model, &samples, 0)?);
    let extra = format!(",\"windows\":1,\"window_ms\":{:.3}", times[0]);
    report("after_1_window", &memory()?, &before, &extra);

    for window in 1..WINDOWS {
        synthesize(&mut samples, window);
        times.push(embed(&model, &samples, window)?);
    }
    let after = memory()?;
    times.sort_by(f64::total_cmp);
    let median = (times[WINDOWS / 2 - 1] + times[WINDOWS / 2]) / 2.0;
    let slowest = times[WINDOWS - 1];
    let extra = format!(
        ",\"windows\":{WINDOWS},\"median_window_ms\":{median:.3},\"slowest_window_ms\":{slowest:.3}"
    );
    report("after_200_windows", &after, &before, &extra);
    Ok(())
}
