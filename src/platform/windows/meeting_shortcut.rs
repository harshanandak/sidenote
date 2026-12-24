//! A thread message queue keeps the shortcut independent of window visibility.
use crate::core::{UiPrefs, state_dir};
use std::{
    ptr::null_mut,
    sync::{Mutex, mpsc},
    thread,
};
use windows_sys::Win32::{
    System::Threading::GetCurrentThreadId,
    UI::{
        Input::KeyboardAndMouse::{MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey},
        WindowsAndMessaging::{
            GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_HOTKEY, WM_QUIT,
        },
    },
};

struct Listener(u32, thread::JoinHandle<()>);

impl Listener {
    fn start((mask, key): (u32, u32), press: fn()) -> Option<Self> {
        let (ready, rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("meeting-shortcut".into())
            .spawn(move || {
                // SAFETY: this thread owns the queue and registration. MSG is writable throughout.
                unsafe {
                    let mut msg: MSG = std::mem::zeroed();
                    PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
                    if RegisterHotKey(null_mut(), 1, mask | MOD_NOREPEAT, key) == 0 {
                        return;
                    }
                    if ready.send(GetCurrentThreadId()).is_ok() {
                        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                            if msg.message == WM_HOTKEY && msg.wParam == 1 {
                                press();
                            }
                        }
                    }
                    UnregisterHotKey(null_mut(), 1);
                }
            })
            .ok()?;
        Some(Self(rx.recv().ok()?, worker))
    }

    fn stop(self) {
        // SAFETY: the startup handshake guarantees a queue before the first post.
        if unsafe { PostThreadMessageW(self.0, WM_QUIT, 0, 0) } != 0 {
            let _ = self.1.join();
        }
    }
}

#[derive(Default)]
struct Registration {
    press: Option<fn()>,
    listener: Option<Listener>,
    failed: bool,
}

static REG: Mutex<Option<Registration>> = Mutex::new(None);

pub(crate) struct Desktop;
pub(crate) fn desktop() -> Desktop {
    *REG.lock().unwrap() = Some(Registration::default());
    Desktop
}

impl Drop for Desktop {
    fn drop(&mut self) {
        if let Some(old) = REG.lock().unwrap().take().and_then(|reg| reg.listener) {
            old.stop();
        }
    }
}

pub fn initialize(press: fn()) {
    if let Some(reg) = REG.lock().unwrap().as_mut() {
        reg.press = Some(press);
        reg.apply(UiPrefs::meeting_shortcut(&state_dir()).as_deref());
    }
}

impl Registration {
    fn apply(&mut self, value: Option<&str>) {
        if let Some(old) = self.listener.take() {
            old.stop();
        }
        self.failed = false;
        if let (Some(keys), Some(press)) = (value.and_then(UiPrefs::shortcut_keys), self.press) {
            self.listener = Listener::start(keys, press);
            self.failed = self.listener.is_none();
            if self.failed {
                eprintln!("Could not register the meeting shortcut. It may already be in use.");
            }
        }
    }
}

/// Settings uses None to disable. A conflict leaves the saved choice available for editing.
pub fn set(value: Option<&str>) -> std::io::Result<()> {
    UiPrefs::save_meeting_shortcut(&state_dir(), value)?;
    if let Some(reg) = REG.lock().unwrap().as_mut() {
        reg.apply(value);
    }
    Ok(())
}

pub fn failed() -> bool {
    REG.lock().unwrap().as_ref().is_some_and(|reg| reg.failed)
}
