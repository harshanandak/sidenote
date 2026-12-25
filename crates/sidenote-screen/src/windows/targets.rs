//! Lists displays and ordinary visible windows by label and checks that a chosen
//! source still refers to the same display or window and process before capture.

use crate::{Bounds, MAX_LABEL, MAX_TARGETS, Target};

pub const SOURCE_GONE: &str = "That screen or window is gone. Choose another.";
pub const WINDOW_GONE: &str = "That window is no longer open. Choose another.";
pub const DISPLAY_GONE: &str = "That display is no longer connected. Choose another.";
pub const WINDOW_CHANGED: &str = "That window changed before recording began. Choose another.";
pub const DISPLAY_CHANGED: &str = "That display changed before recording began. Choose another.";

/// Raw display snapshot before filtering and labeling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayInfo {
    pub handle: isize,
    pub device: String,
    pub bounds: Bounds,
    pub primary: bool,
}

/// Raw window snapshot before filtering and labeling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    pub visible: bool,
    pub cloaked: bool,
    pub tool_window: bool,
    pub app_window: bool,
    pub has_owner: bool,
}

/// Saved identity of one listed source for pre-capture validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceIdentity {
    Display {
        handle: isize,
        device: String,
        bounds: Bounds,
    },
    Window {
        hwnd: isize,
        pid: u32,
    },
}

/// One listed source paired with its identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub target: Target,
    pub identity: SourceIdentity,
}

/// A point-in-time list of displays and windows with stable session-local ids.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    entries: Vec<Entry>,
}

impl Catalog {
    /// Builds a catalog from raw display and window snapshots.
    pub fn from_snapshots(
        displays: Vec<DisplayInfo>,
        windows: Vec<WindowInfo>,
        app_pid: u32,
    ) -> Self {
        let mut entries = Vec::new();
        let mut next_id: u64 = 1;
        let mut displays = displays;
        displays.sort_by(|a, b| {
            (!a.primary)
                .cmp(&!b.primary)
                .then_with(|| a.bounds.y.cmp(&b.bounds.y))
                .then_with(|| a.bounds.x.cmp(&b.bounds.x))
                .then_with(|| a.device.cmp(&b.device))
        });
        for (index, display) in displays.into_iter().take(MAX_TARGETS).enumerate() {
            let label = if display.primary {
                format!("Display {} (Main)", index + 1)
            } else {
                format!("Display {}", index + 1)
            };
            entries.push(Entry {
                target: Target {
                    id: next_id,
                    window: false,
                    label,
                    bounds: Some(display.bounds),
                },
                identity: SourceIdentity::Display {
                    handle: display.handle,
                    device: display.device,
                    bounds: display.bounds,
                },
            });
            next_id += 1;
        }
        for window in windows {
            if entries.len() >= MAX_TARGETS {
                break;
            }
            if !is_ordinary_window(&window, app_pid) {
                continue;
            }
            let title = window.title.trim();
            entries.push(Entry {
                target: Target {
                    id: next_id,
                    window: true,
                    label: title.chars().take(MAX_LABEL).collect(),
                    bounds: None,
                },
                identity: SourceIdentity::Window {
                    hwnd: window.hwnd,
                    pid: window.pid,
                },
            });
            next_id += 1;
        }
        Self { entries }
    }

    pub fn targets(&self) -> Vec<Target> {
        self.entries.iter().map(|e| e.target.clone()).collect()
    }

    pub fn identity(&self, id: u64) -> Option<&SourceIdentity> {
        self.entries
            .iter()
            .find(|e| e.target.id == id)
            .map(|e| &e.identity)
    }

    /// Checks that `id` still refers to the same display or window and process in `current`.
    /// Never falls back to another display or window.
    pub fn validate(
        &self,
        id: u64,
        displays: &[DisplayInfo],
        windows: &[WindowInfo],
    ) -> Result<SourceIdentity, String> {
        let saved = self.identity(id).ok_or_else(|| SOURCE_GONE.to_owned())?;
        validate_identity(saved, displays, windows)
    }
}

/// Checks whether a window snapshot is an ordinary, user-facing window outside `app_pid`.
pub fn is_ordinary_window(window: &WindowInfo, app_pid: u32) -> bool {
    if window.pid == 0 || window.pid == app_pid {
        return false;
    }
    if !window.visible || window.cloaked {
        return false;
    }
    if window.tool_window {
        return false;
    }
    if window.has_owner && !window.app_window {
        return false;
    }
    !window.title.trim().is_empty()
}

/// Revalidates one saved identity against fresh snapshots, failing plainly on any mismatch.
pub fn validate_identity(
    saved: &SourceIdentity,
    displays: &[DisplayInfo],
    windows: &[WindowInfo],
) -> Result<SourceIdentity, String> {
    match saved {
        SourceIdentity::Display {
            handle,
            device,
            bounds,
        } => {
            let found = displays
                .iter()
                .find(|d| d.handle == *handle || (!device.is_empty() && d.device == *device))
                .ok_or_else(|| DISPLAY_GONE.to_owned())?;
            if found.handle != *handle || found.device != *device || found.bounds != *bounds {
                return Err(DISPLAY_CHANGED.to_owned());
            }
            Ok(saved.clone())
        }
        SourceIdentity::Window { hwnd, pid } => {
            let found = windows
                .iter()
                .find(|w| w.hwnd == *hwnd)
                .ok_or_else(|| WINDOW_GONE.to_owned())?;
            if found.pid != *pid || !found.visible || found.cloaked {
                return Err(WINDOW_CHANGED.to_owned());
            }
            Ok(saved.clone())
        }
    }
}

/// Captures displays and windows in physical pixels on Windows.
pub fn snapshot() -> Result<(Vec<DisplayInfo>, Vec<WindowInfo>), String> {
    #[cfg(windows)]
    {
        let _physical = PhysicalPixels::enter()?;
        Ok((enumerate_displays()?, enumerate_windows()?))
    }
    #[cfg(not(windows))]
    {
        Err(crate::NOT_HERE.into())
    }
}

/// Lists available targets for the current platform without capturing pixels or sound.
pub fn list(app_pid: u32) -> Result<Vec<Target>, String> {
    let (displays, windows) = snapshot()?;
    Ok(Catalog::from_snapshots(displays, windows, app_pid).targets())
}

/// Makes Windows report real pixels on this thread. Without it, a process that hasn't
/// declared itself aware of scaling gets the scaled-down size of a display above 100%.
#[cfg(windows)]
struct PhysicalPixels(windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT);

#[cfg(windows)]
impl PhysicalPixels {
    fn enter() -> Result<Self, String> {
        use windows_sys::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
        };
        // SAFETY: the argument is a documented constant; only this thread changes.
        let before =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if before.is_null() {
            return Err("Couldn't read the size of the connected displays.".into());
        }
        Ok(Self(before))
    }
}

#[cfg(windows)]
impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        // SAFETY: the value came from the matching call on this thread.
        unsafe { windows_sys::Win32::UI::HiDpi::SetThreadDpiAwarenessContext(self.0) };
    }
}

#[cfg(windows)]
pub fn enumerate_displays() -> Result<Vec<DisplayInfo>, String> {
    use windows_sys::Win32::Foundation::{BOOL, LPARAM, RECT, TRUE};
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

    unsafe extern "system" fn callback(
        monitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        // SAFETY: `data` is the `&mut Vec<DisplayInfo>` passed to `EnumDisplayMonitors`.
        let list = unsafe { &mut *(data as *mut Vec<DisplayInfo>) };
        // SAFETY: the structure contains only integers and arrays of integers.
        let mut info: MONITORINFOEXW = unsafe { std::mem::zeroed() };
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: the callback supplies the monitor. The full writable EXW structure
        // SAFETY: starts with MONITORINFO, and cbSize describes the full allocation.
        let ok = unsafe {
            GetMonitorInfoW(monitor, std::ptr::from_mut(&mut info).cast::<MONITORINFO>())
        };
        if ok != 0 {
            let r = info.monitorInfo.rcMonitor;
            let w = r.right.saturating_sub(r.left).max(0) as u32;
            let h = r.bottom.saturating_sub(r.top).max(0) as u32;
            if w > 0 && h > 0 {
                let len = info
                    .szDevice
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(info.szDevice.len());
                list.push(DisplayInfo {
                    handle: monitor as isize,
                    device: String::from_utf16_lossy(&info.szDevice[..len]),
                    bounds: Bounds {
                        x: r.left,
                        y: r.top,
                        w,
                        h,
                    },
                    primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
                });
            }
        }
        TRUE
    }

    let mut displays = Vec::new();
    // SAFETY: `displays` outlives the synchronous enumeration callback.
    let ok = unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(callback),
            (&mut displays as *mut Vec<DisplayInfo>) as LPARAM,
        )
    };
    if ok == 0 {
        return Err("Couldn't list the connected displays.".into());
    }
    Ok(displays)
}

#[cfg(windows)]
pub fn enumerate_windows() -> Result<Vec<WindowInfo>, String> {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, TRUE};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongW, GetWindowTextLengthW,
        GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, WS_EX_APPWINDOW,
        WS_EX_TOOLWINDOW,
    };

    unsafe extern "system" fn callback(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the `&mut Vec<WindowInfo>` passed to `EnumWindows`.
        let list = unsafe { &mut *(data as *mut Vec<WindowInfo>) };
        // SAFETY: The callback supplies a borrowed HWND. IsWindow accepts stale handles.
        if unsafe { IsWindow(hwnd) } == 0 {
            return TRUE;
        }
        // SAFETY: Visibility is queried by value for the borrowed callback handle.
        let visible = unsafe { IsWindowVisible(hwnd) } != 0;
        let mut pid = 0u32;
        // SAFETY: pid is a writable DWORD for the duration of the call.
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        // SAFETY: GWL_EXSTYLE selects a scalar style value on the borrowed window.
        let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        let tool_window = (ex_style & WS_EX_TOOLWINDOW) != 0;
        let app_window = (ex_style & WS_EX_APPWINDOW) != 0;
        // SAFETY: GW_OWNER returns a borrowed handle, only checked for null.
        let has_owner = unsafe { !GetWindow(hwnd, GW_OWNER).is_null() };
        let mut cloaked_val = 0u32;
        // SAFETY: DWMWA_CLOAKED writes a DWORD to the sized, aligned local buffer.
        let hr = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED as u32,
                (&mut cloaked_val as *mut u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
        };
        let cloaked = hr == 0 && cloaked_val != 0;
        // SAFETY: The callback HWND is borrowed and the query takes no buffer.
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        let title = if len > 0 {
            let mut buf = vec![0u16; len.saturating_add(1) as usize];
            // SAFETY: buf is writable for the supplied count in UTF-16 units including NUL.
            let written = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
            if written > 0 {
                String::from_utf16_lossy(&buf[..written as usize])
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        list.push(WindowInfo {
            hwnd: hwnd as isize,
            pid,
            title,
            visible,
            cloaked,
            tool_window,
            app_window,
            has_owner,
        });
        TRUE
    }

    let mut windows = Vec::new();
    // SAFETY: `windows` outlives the synchronous enumeration callback.
    let ok = unsafe {
        EnumWindows(
            Some(callback),
            (&mut windows as *mut Vec<WindowInfo>) as LPARAM,
        )
    };
    if ok == 0 {
        return Err("Couldn't list the open windows.".into());
    }
    Ok(windows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(handle: isize, device: &str, bounds: Bounds, primary: bool) -> DisplayInfo {
        DisplayInfo {
            handle,
            device: device.into(),
            bounds,
            primary,
        }
    }

    fn window(hwnd: isize, pid: u32, title: &str) -> WindowInfo {
        WindowInfo {
            hwnd,
            pid,
            title: title.into(),
            visible: true,
            cloaked: false,
            tool_window: false,
            app_window: false,
            has_owner: false,
        }
    }

    #[test]
    fn filters_own_hidden_cloaked_tool_owned_and_untitled_windows() {
        let mut hidden = window(2, 200, "Hidden");
        hidden.visible = false;
        let mut cloaked = window(3, 200, "Cloaked");
        cloaked.cloaked = true;
        let mut tool = window(4, 200, "Palette");
        tool.tool_window = true;
        let mut owned = window(5, 200, "Dialog");
        owned.has_owner = true;
        let mut owned_app = window(6, 200, "Popout");
        owned_app.has_owner = true;
        owned_app.app_window = true;
        let own = window(7, 999, "SideNote");
        let untitled = window(8, 200, "   ");
        let editor = window(9, 300, "Editor");

        let catalog = Catalog::from_snapshots(
            Vec::new(),
            vec![
                hidden, cloaked, tool, owned, owned_app, own, untitled, editor,
            ],
            999,
        );
        let targets = catalog.targets();
        let labels: Vec<&str> = targets.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, ["Popout", "Editor"]);
    }

    #[test]
    fn many_windows_and_long_titles_stay_within_the_limits() {
        let bounds = Bounds {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        let windows = (1..=400).map(|n| window(n, 200, &"é".repeat(5_000)));
        let targets = Catalog::from_snapshots(
            vec![display(1, r"\\.\DISPLAY1", bounds, true)],
            windows.collect(),
            999,
        )
        .targets();
        assert_eq!(targets.len(), MAX_TARGETS);
        assert!(!targets[0].window);
        assert_eq!(targets[1].label.chars().count(), MAX_LABEL);
    }

    #[test]
    fn displays_alone_cannot_exceed_the_source_limit() {
        let bounds = Bounds {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
        };
        let displays = (0..=MAX_TARGETS)
            .map(|i| display(i as isize, "screen", bounds, i == 0))
            .collect();
        assert_eq!(
            Catalog::from_snapshots(displays, Vec::new(), 1)
                .targets()
                .len(),
            MAX_TARGETS
        );
    }

    #[test]
    fn displays_keep_negative_origins_and_mixed_scale_bounds() {
        let main = display(
            1,
            r"\\.\DISPLAY1",
            Bounds {
                x: 0,
                y: 0,
                w: 2560,
                h: 1440,
            },
            true,
        );
        let left = display(
            2,
            r"\\.\DISPLAY2",
            Bounds {
                x: -1920,
                y: 0,
                w: 1920,
                h: 1080,
            },
            false,
        );
        let above = display(
            3,
            r"\\.\DISPLAY3",
            Bounds {
                x: 0,
                y: -2160,
                w: 3840,
                h: 2160,
            },
            false,
        );
        let catalog = Catalog::from_snapshots(vec![left, above, main], Vec::new(), 100);
        let targets = catalog.targets();
        assert_eq!(targets.len(), 3);
        assert_eq!(targets[0].label, "Display 1 (Main)");
        assert_eq!(targets[0].bounds.unwrap().x, 0);
        assert_eq!(targets[1].label, "Display 2");
        assert_eq!(targets[1].bounds.unwrap().y, -2160);
        assert_eq!(targets[2].label, "Display 3");
        assert_eq!(targets[2].bounds.unwrap().x, -1920);
        assert!(targets.iter().all(|t| !t.window && t.bounds.is_some()));
    }

    #[test]
    fn validation_catches_reused_hwnd_vanished_window_and_unplugged_or_changed_display() {
        let main = display(
            10,
            r"\\.\DISPLAY1",
            Bounds {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080,
            },
            true,
        );
        let side = display(
            20,
            r"\\.\DISPLAY2",
            Bounds {
                x: 1920,
                y: 0,
                w: 2560,
                h: 1440,
            },
            false,
        );
        let editor = window(50, 300, "Editor");
        let catalog =
            Catalog::from_snapshots(vec![main.clone(), side.clone()], vec![editor.clone()], 100);

        assert!(
            catalog
                .validate(
                    1,
                    &[main.clone(), side.clone()],
                    std::slice::from_ref(&editor)
                )
                .is_ok()
        );
        assert_eq!(
            catalog.validate(
                2,
                std::slice::from_ref(&main),
                std::slice::from_ref(&editor)
            ),
            Err(DISPLAY_GONE.into())
        );

        let moved = display(
            20,
            r"\\.\DISPLAY2",
            Bounds {
                x: 1920,
                y: 120,
                w: 3840,
                h: 2160,
            },
            false,
        );
        assert_eq!(
            catalog.validate(2, &[main.clone(), moved], std::slice::from_ref(&editor)),
            Err(DISPLAY_CHANGED.into())
        );

        assert_eq!(
            catalog.validate(3, &[main.clone(), side.clone()], &[]),
            Err(WINDOW_GONE.into())
        );

        let reused = window(50, 404, "Other App");
        assert_eq!(
            catalog.validate(3, &[main, side], &[reused]),
            Err(WINDOW_CHANGED.into())
        );
        assert_eq!(catalog.validate(99, &[], &[]), Err(SOURCE_GONE.into()));
    }

    #[cfg(windows)]
    #[test]
    fn windows_enumeration_succeeds() {
        let targets = list(std::process::id()).expect("target listing should succeed on Windows");
        assert!(targets.len() <= MAX_TARGETS);
    }
}
