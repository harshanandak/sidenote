use std::{
    fs, io,
    path::{Path, PathBuf},
};
pub fn show_error(_message: &str) {
    eprintln!("{}", super::UNAVAILABLE);
}
pub fn process_running(pid: u32) -> bool {
    unsafe {
        libc::kill(pid as i32, 0) == 0
            || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}
pub fn hex_running() -> io::Result<bool> {
    Err(super::unavailable())
}
pub fn updater_child() -> io::Result<Option<u32>> {
    Err(super::unavailable())
}
pub fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)?;
    let sync = |dir: &Path| fs::File::open(dir)?.sync_all();
    let result = to
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))
        .and_then(|dir| {
            #[cfg(all(test, target_os = "linux"))]
            {
                crate::core::store_io::REPLACE_PARENT_SYNC
                    .take()
                    .map_or_else(|| sync(dir), |hook| hook(dir))
            }
            #[cfg(not(all(test, target_os = "linux")))]
            {
                sync(dir)
            }
        });
    result.map_err(crate::core::store_io::written_not_durable)
}
/// Moves `from` to `to` without replacing it; the one folder sync covers both names.
pub fn publish_file(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)?;
    let _ = fs::remove_file(from);
    fs::File::open(to.parent().ok_or(io::ErrorKind::InvalidInput)?)?.sync_all()
}
pub struct Instance {
    _lock: fs::File,
}
#[cfg(target_os = "linux")]
#[path = "desktop_lock.rs"]
mod desktop_lock;
pub fn single_instance() -> io::Result<Option<Instance>> {
    #[cfg(target_os = "linux")]
    {
        desktop_lock::acquire(&crate::core::state_dir())
            .map(|lock| lock.map(|file| Instance { _lock: file }))
    }
    #[cfg(not(target_os = "linux"))]
    Err(super::unavailable())
}
/// Calls `opened` with the launcher's activation token whenever Sidenote is started again while
/// this process holds the desktop lock. Does nothing in a process without the lock.
#[cfg(target_os = "linux")]
pub fn on_second_launch(opened: impl Fn(String) + Send + 'static) {
    desktop_lock::on_second_launch(opened);
}
#[cfg(target_os = "linux")]
fn worker_executable(pid: u32) -> io::Result<PathBuf> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) as i32 };
    if raw < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    // Child::id uses our PID namespace; fdinfo's Pid uses the namespace of this /proc.
    // Pin the task while resolving its executable, without remounting proc or dropping checks.
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", fd.as_raw_fd()))?;
    let visible = info
        .lines()
        .find_map(|line| line.strip_prefix("Pid:"))
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|pid| *pid > 0)
        .ok_or_else(|| io::Error::other("WORKER_PID_UNAVAILABLE"))?;
    fs::read_link(format!("/proc/{visible}/exe"))
}
// Commands are configured before spawn by the Unix CommandExt adapter.
pub struct ProcessJob(u32);
impl ProcessJob {
    pub fn attach(child: &std::process::Child) -> io::Result<Self> {
        let pid = child.id();
        #[cfg(target_os = "linux")]
        if !worker_executable(pid)
            .is_ok_and(|p| p.file_name() == Some(std::ffi::OsStr::new("sidenote-linux-worker")))
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                sidenote_sync::tree_worker::UNAVAILABLE,
            ));
        }
        if unsafe { libc::getpgid(pid as i32) } != pid as i32 {
            return Err(io::Error::other("WORKER_CONTAINMENT_REQUIRED"));
        }
        Ok(Self(pid))
    }
}
impl Drop for ProcessJob {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        sidenote_sync::containment::kill_group(self.0);
    }
}
/// Unix children are contained by the worker before they run, so there is nothing to resume.
pub fn resume_suspended(_child: &std::process::Child) -> io::Result<()> {
    Ok(())
}
pub fn set_window_icon(_hwnd: isize) {}
pub fn fit_to_work_area(_hwnd: isize, want: (f32, f32)) -> (f32, f32) {
    want
}
pub fn open_folder(path: &Path) -> io::Result<()> {
    if !crate::service::ui_allowed() {
        return Err(super::unavailable());
    }
    let path = path.canonicalize()?;
    if !path.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    let status = std::process::Command::new("xdg-open")
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(super::unavailable())
    }
}
pub fn reveal_file(path: &Path) -> io::Result<()> {
    let path = path.canonicalize()?;
    open_folder(path.parent().ok_or(io::ErrorKind::InvalidInput)?)
}
pub fn guard_window_close(_hwnd: isize, _request: impl Fn() + 'static) -> io::Result<()> {
    Err(super::unavailable())
}
pub fn save_html_dialog(_name: &str) -> io::Result<Option<PathBuf>> {
    Err(super::unavailable())
}
pub fn copy_file(_path: &Path) -> io::Result<()> {
    Err(super::unavailable())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::platform::CommandExt;
    #[test]
    fn publish_file_moves_the_staged_name_and_never_replaces() {
        let root = tempfile::tempdir().unwrap();
        let (from, to) = (root.path().join(".staged.tmp"), root.path().join("saved"));
        std::fs::write(&from, b"first").unwrap();
        super::publish_file(&from, &to).unwrap();
        assert!(!from.exists());
        assert_eq!(std::fs::read(&to).unwrap(), b"first");

        std::fs::write(&from, b"second").unwrap();
        let error = super::publish_file(&from, &to).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(from.exists());
        assert_eq!(std::fs::read(&to).unwrap(), b"first");
    }

    #[test]
    fn direct_process_limits_do_not_substitute_for_a_worker_scope() -> io::Result<()> {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("60")
            .creation_flags(0)
            .spawn()?;
        let error = ProcessJob::attach(&child)
            .err()
            .expect("direct helpers must fail closed");
        assert_eq!(error.kind(), io::ErrorKind::Unsupported);
        let limits = fs::read_to_string(format!("/proc/{}/limits", child.id()))?;
        let memory = limits
            .lines()
            .find(|l| l.starts_with("Max address space"))
            .unwrap();
        assert!(memory.contains("536870912"));
        let cpu = limits
            .lines()
            .find(|l| l.starts_with("Max cpu time"))
            .unwrap();
        assert!(cpu.contains("120"));
        sidenote_sync::containment::kill_group(child.id());
        assert!(!child.wait()?.success());
        Ok(())
    }
}
