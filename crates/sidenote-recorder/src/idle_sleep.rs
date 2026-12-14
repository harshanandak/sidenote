//! Ported from Hex `src/audio/idle_sleep.rs` (@007218615, MIT; see `THIRD_PARTY_NOTICES.md` at the repository root).
//! Adapted to Sidenote types; Hex-default behaviour is preserved. Hex held this guard from its meeting recorder (`src/meeting.rs`) and its dictation suppressor; Sidenote's native recorder holds it for the same span. Hex's Windows build used `windows-sys` raw calls and its Linux build used logind over D-Bus; this port uses the `windows` crate Sidenote already depends on, and makes the non-Windows platforms a no-op guard (Sidenote's native capture is Windows-only, and the recorder crate carries no D-Bus or IOKit dependency). Starting one may wait on the OS, so callers start it off the capture loop.

use std::sync::atomic::{AtomicUsize, Ordering};

/// Guards alive now, whether or not the OS granted them.
static HELD: AtomicUsize = AtomicUsize::new(0);

/// Prevents idle sleep until dropped. When the OS refuses, the guard still counts as recording ([`held`]).
pub fn prevent_sleep() -> Option<PreventSleep> {
    let platform = platform::PreventSleep::start().ok();
    HELD.fetch_add(1, Ordering::AcqRel);
    Some(PreventSleep {
        _platform: platform,
    })
}

/// Whether a recording holds idle-sleep prevention now: some guard is alive.
pub fn held() -> bool {
    HELD.load(Ordering::Acquire) > 0
}

/// Idle-sleep prevention, held until dropped.
pub struct PreventSleep {
    _platform: Option<platform::PreventSleep>,
}

impl Drop for PreventSleep {
    fn drop(&mut self) {
        HELD.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(windows)]
mod platform {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Power::{
        PowerClearRequest, PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest,
    };
    use windows::Win32::System::Threading::{
        POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
    };
    use windows::core::PWSTR;

    const POWER_REQUEST_CONTEXT_VERSION: u32 = 0;

    /// A power request, unlike `SetThreadExecutionState`, is not tied to the thread that made it.
    pub struct PreventSleep {
        request: windows::Win32::Foundation::HANDLE,
    }

    // SAFETY: A power request handle may be used and closed from any thread.
    unsafe impl Send for PreventSleep {}

    impl PreventSleep {
        pub(super) fn start() -> std::io::Result<Self> {
            let mut reason: Vec<u16> = "Sidenote is recording".encode_utf16().chain([0]).collect();
            let context = REASON_CONTEXT {
                Version: POWER_REQUEST_CONTEXT_VERSION,
                Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                Reason: REASON_CONTEXT_0 {
                    SimpleReasonString: PWSTR(reason.as_mut_ptr()),
                },
            };
            // SAFETY: `context` and its string outlive the call, which copies them.
            let request = unsafe { PowerCreateRequest(&context) }.map_err(std::io::Error::other)?;
            // SAFETY: `request` is the valid handle just created.
            if let Err(error) = unsafe { PowerSetRequest(request, PowerRequestSystemRequired) } {
                // SAFETY: The handle is ours and closed once.
                unsafe {
                    let _ = CloseHandle(request);
                }
                return Err(error.into());
            }
            Ok(Self { request })
        }
    }

    impl Drop for PreventSleep {
        fn drop(&mut self) {
            // SAFETY: The request was set in `start`, and this guard closes it once.
            unsafe {
                let _ = PowerClearRequest(self.request, PowerRequestSystemRequired);
                let _ = CloseHandle(self.request);
            }
        }
    }
}

#[cfg(not(windows))]
mod platform {
    /// No operating-system inhibitor on this platform; the guard still counts as recording.
    pub struct PreventSleep;

    impl PreventSleep {
        pub(super) fn start() -> std::io::Result<Self> {
            Ok(Self)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guards_count_themselves_while_alive() {
        let first = prevent_sleep();
        assert!(held());
        let second = prevent_sleep();
        assert!(held());
        drop(first);
        drop(second);
    }
}
