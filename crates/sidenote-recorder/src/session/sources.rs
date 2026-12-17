//! Opens the platform's microphone and system captures for one recording.
//! Sidenote's own; Hex opens its sources inside each platform's supervisor.

use std::time::Instant;

use crate::backend::{Availability, RecorderError, StartRequest};
use crate::capture::AudioSource;

/// The capture sources for one recording: the microphone track and, when
/// system audio was requested and opened, the system track.
pub struct SourcePair {
    /// The microphone source, when the meeting records the local user.
    pub microphone: Option<Box<dyn AudioSource>>,
    /// The system-output source, when the meeting records remote audio.
    pub system: Option<Box<dyn AudioSource>>,
}

/// Opens the capture sources for one recording on the shared capture clock.
pub type SourceFactory =
    Box<dyn FnMut(&StartRequest, Instant) -> Result<SourcePair, RecorderError> + Send>;

/// Device capture availability for a recorder without an explicit probe.
#[cfg(windows)]
pub(super) fn device_capture_availability() -> Availability {
    Availability::Ready
}

/// Device capture availability for a recorder without an explicit probe.
#[cfg(target_os = "linux")]
pub(super) fn device_capture_availability() -> Availability {
    if crate::capture::pipewire::pw_record_available() {
        Availability::Ready
    } else {
        Availability::Unavailable(crate::capture::pipewire::missing_pw_record_message())
    }
}

/// Device capture availability for a recorder without an explicit probe.
#[cfg(not(any(windows, target_os = "linux")))]
pub(super) fn device_capture_availability() -> Availability {
    Availability::Unavailable(
        "native audio capture is only available on Windows and Linux".to_owned(),
    )
}

/// Opens one microphone capture for the recording's platform.
#[cfg(windows)]
fn open_microphone(
    endpoint_id: Option<&str>,
    clock: Instant,
) -> Result<Box<dyn AudioSource>, RecorderError> {
    crate::capture::wasapi::MicrophoneCapture::open(endpoint_id, clock)
        .map(|capture| Box::new(capture) as Box<dyn AudioSource>)
}

/// Opens one microphone capture for the recording's platform.
#[cfg(target_os = "linux")]
fn open_microphone(
    endpoint_id: Option<&str>,
    clock: Instant,
) -> Result<Box<dyn AudioSource>, RecorderError> {
    crate::capture::pipewire::MicrophoneCapture::open(endpoint_id, clock)
        .map(|capture| Box::new(capture) as Box<dyn AudioSource>)
}

/// Opens one system-audio capture for the recording's platform and source
/// choice. Windows uses WASAPI process loopback for an app; Linux uses
/// PipeWire for both choices.
#[cfg(windows)]
fn open_system(
    choice: &crate::capture::audio_source::SourceChoice,
    clock: Instant,
) -> Result<Box<dyn AudioSource>, RecorderError> {
    match choice {
        crate::capture::audio_source::SourceChoice::All => {
            crate::capture::loopback::SystemCapture::open(clock)
                .map(|capture| Box::new(capture) as Box<dyn AudioSource>)
        }
        crate::capture::audio_source::SourceChoice::App { id, .. } => {
            crate::capture::process_loopback::ProcessLoopbackCapture::open(id, clock)
                .map(|capture| Box::new(capture) as Box<dyn AudioSource>)
        }
    }
}

/// Opens one system-audio capture for the recording's platform and source
/// choice. Windows uses WASAPI process loopback for an app; Linux uses
/// PipeWire for both choices.
#[cfg(target_os = "linux")]
fn open_system(
    choice: &crate::capture::audio_source::SourceChoice,
    clock: Instant,
) -> Result<Box<dyn AudioSource>, RecorderError> {
    crate::capture::pipewire::SystemCapture::open(choice.clone(), clock)
        .map(|capture| Box::new(capture) as Box<dyn AudioSource>)
}

/// Opens and supervises the real captures for one recording.
#[cfg(any(windows, target_os = "linux"))]
pub fn open_device_sources(
    request: &StartRequest,
    clock: Instant,
) -> Result<SourcePair, RecorderError> {
    let microphone_id = request.microphone.clone();
    let reopen_id = microphone_id.clone();
    let microphone = open_microphone(microphone_id.as_deref(), clock)?;
    let microphone = crate::capture::supervisor::Supervised::new(
        microphone,
        move || open_microphone(reopen_id.as_deref(), clock),
        Some(crate::capture::supervisor::STALL_TIMEOUT),
    );
    let system = if request.system_audio {
        let choice = request.system_source.clone();
        let reopen_choice = choice.clone();
        let capture = open_system(&choice, clock)?;
        Some(Box::new(crate::capture::supervisor::Supervised::new(
            capture,
            move || open_system(&reopen_choice, clock),
            None,
        )) as Box<dyn AudioSource>)
    } else {
        None
    };
    Ok(SourcePair {
        microphone: Some(Box::new(microphone)),
        system,
    })
}

/// Opens the real captures, or refuses on targets without native capture.
pub(super) fn open_default_sources(
    request: &StartRequest,
    clock: Instant,
) -> Result<SourcePair, RecorderError> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        open_device_sources(request, clock)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (request, clock);
        Err(RecorderError::Unavailable(
            "native audio capture is only available on Windows and Linux".to_owned(),
        ))
    }
}
