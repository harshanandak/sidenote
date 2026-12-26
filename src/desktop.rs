//! Shared desktop launch policy; screens and native window hooks are supplied separately.
use crate::platform;
use std::io;

pub mod startup;
use startup::probe;

pub fn start_interactive(process_started: std::time::Instant, headless: bool) -> bool {
    if headless || probe::active() {
        return false;
    }
    startup::start(process_started);
    true
}

pub fn run(process_started: std::time::Instant, open_screens: impl FnOnce()) {
    if crate::service::role() != crate::service::DeviceRole::Full {
        eprintln!("UNAVAILABLE_ON_PLATFORM");
        return;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(flag) = missing_tooling_flag(
        args.iter().map(String::as_str),
        !rune::tooling::flags().is_empty(),
    ) {
        eprintln!(
            "{flag} requires Rune agent tooling; rebuild with --features rune/tooling (debug builds include it automatically)."
        );
        std::process::exit(2);
    }
    let headless = headless_args(args);
    #[cfg(windows)]
    let _proof_instance = probe::instance_lock();
    #[cfg(windows)]
    let reconcile = crate::hex_reconcile::enable_startup;
    #[cfg(not(windows))]
    let reconcile = || {};
    let desktop_begin = std::time::Instant::now();
    let _instance = match launch_instance(
        headless || probe::active(),
        false,
        platform::single_instance,
        reconcile,
    ) {
        Ok(DesktopInstance::Bypassed) => None,
        Ok(DesktopInstance::Refused) => return,
        Ok(DesktopInstance::Acquired(instance)) => Some(instance),
        Err(_) => {
            #[cfg(windows)]
            platform::show_error(
                "Sidenote could not check whether it is already open. Reopen Sidenote to try again. If this continues, restart Windows.",
            );
            #[cfg(not(windows))]
            platform::show_error("Sidenote could not acquire its desktop instance lock.");
            return;
        }
    };
    let instance_ready = std::time::Instant::now();
    #[cfg(windows)]
    let _update_window = if probe::active() {
        let guard =
            crate::core::store_io::lock(&crate::updates::directory().join("update-window.lock"))
                .unwrap_or_else(|_| probe::fail("STARTUP_PROBE_UPDATE_LOCK"));
        Some(Some(guard))
    } else if headless {
        None
    } else {
        match crate::updates::window_lock() {
            Ok(guard) => Some(guard),
            Err(crate::updates::WindowLockError::AlreadyOpen) => return,
            Err(crate::updates::WindowLockError::Io(error)) => {
                let message = match error.kind() {
                    std::io::ErrorKind::PermissionDenied => {
                        "Sidenote cannot access its update folder. Check your Windows account's folder permissions, then reopen Sidenote."
                    }
                    _ => {
                        "Sidenote could not open its update lock. Check that your local drive is available and has free space, then reopen Sidenote."
                    }
                };
                platform::show_error(message);
                return;
            }
        }
    };
    probe::mark(probe::Stage::LocksAcquired, std::time::Instant::now);
    let locks_ready = std::time::Instant::now();
    if start_interactive(process_started, headless) {
        #[cfg(windows)]
        if let Some(&(begin, end)) = startup::UPDATE_TIMES.get() {
            startup::observe(startup::UPDATE_BEGIN, begin);
            startup::observe(startup::UPDATE_END, end);
        }
        startup::observe(startup::DESKTOP_BEGIN, desktop_begin);
        startup::observe(startup::INSTANCE_READY, instance_ready);
        startup::observe(startup::WINDOW_LOCK_READY, locks_ready);
        let pass = crate::recorder::RecoveryPass::begin();
        let _ = std::thread::Builder::new()
            .name("meeting-recovery".into())
            .spawn(move || {
                let _pass = pass;
                if !matches!(
                    crate::recorder::native_availability(),
                    sidenote_recorder::Availability::Ready
                ) {
                    return;
                }
                sidenote_recorder::session::recovery::recover(
                    &crate::core::meetings_dir(),
                    crate::recorder::worker_transcriber,
                    crate::listener::log_process,
                );
            });
    }
    if !headless {
        rune::warm_gpu(Default::default());
    }
    #[cfg(windows)]
    let _shortcut = (!headless && !probe::active()).then(platform::meeting_shortcut::desktop);
    startup::observe(startup::SCREENS_BEGIN, std::time::Instant::now());
    open_screens();
    if probe::active() {
        probe::fail("STARTUP_PROBE_NATIVE_FRAME_UNAVAILABLE");
    }
    crate::recorder::cancel_speaker_passes(std::time::Duration::from_secs(3));
    // Stop Ask and Memory helpers before exiting so their processes and scratch folders go with them.
    crate::core::ask::cancel_all(std::time::Duration::from_secs(3));
    startup::flush();
    std::process::exit(0);
}

pub fn detect_hex_installation() -> crate::hex_install::Installation {
    #[cfg(windows)]
    crate::hex_reconcile::startup();
    crate::hex_install::detect()
}

enum DesktopInstance<T> {
    Bypassed,
    Refused,
    Acquired(T),
}

fn launch_instance<T>(
    headless: bool,
    offscreen: bool,
    lock: impl FnOnce() -> io::Result<Option<T>>,
    reconcile: impl FnOnce(),
) -> io::Result<DesktopInstance<T>> {
    if headless || offscreen {
        return Ok(DesktopInstance::Bypassed);
    }
    match lock()? {
        Some(instance) => {
            reconcile();
            Ok(DesktopInstance::Acquired(instance))
        }
        None => Ok(DesktopInstance::Refused),
    }
}

fn missing_tooling_flag<'a>(
    args: impl IntoIterator<Item = &'a str>,
    tooling_enabled: bool,
) -> Option<&'a str> {
    if tooling_enabled {
        return None;
    }
    args.into_iter().find(|arg| {
        matches!(
            *arg,
            "--snap"
                | "--tree"
                | "--script"
                | "--frames"
                | "--video"
                | "--strip"
                | "--list-scenes"
                | "--scene"
                | "--help"
        )
    })
}

fn headless_args(args: impl IntoIterator<Item = String>) -> bool {
    args.into_iter().any(|arg| {
        matches!(
            arg.as_str(),
            "--snap"
                | "--tree"
                | "--script"
                | "--frames"
                | "--video"
                | "--strip"
                | "--export-chats"
                | "--list-scenes"
                | "--help"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{DesktopInstance, headless_args, launch_instance, missing_tooling_flag};
    use std::{cell::RefCell, io};

    #[test]
    fn headless_and_offscreen_skip_lock_and_reconciliation() {
        for (headless, offscreen) in [(true, false), (false, true)] {
            let result = launch_instance::<()>(
                headless,
                offscreen,
                || panic!("non-interactive launch attempted the desktop lock"),
                || panic!("non-interactive launch started reconciliation"),
            );
            assert!(matches!(result, Ok(DesktopInstance::Bypassed)));
        }
    }

    #[test]
    fn refused_or_failed_lock_skips_reconciliation() {
        let reconcile = || panic!("a launch without the desktop lock started reconciliation");
        let refused = launch_instance::<()>(false, false, || Ok(None), reconcile);
        assert!(matches!(refused, Ok(DesktopInstance::Refused)));

        let failed = launch_instance::<()>(
            false,
            false,
            || Err(io::ErrorKind::PermissionDenied.into()),
            reconcile,
        );
        assert!(matches!(failed, Err(error) if error.kind() == io::ErrorKind::PermissionDenied));
    }

    #[test]
    fn reconciliation_runs_once_after_acquiring_the_lock() {
        let calls = RefCell::new(Vec::new());
        let result = launch_instance(
            false,
            false,
            || {
                calls.borrow_mut().push("lock");
                Ok(Some(()))
            },
            || calls.borrow_mut().push("reconcile"),
        );
        assert!(matches!(result, Ok(DesktopInstance::Acquired(()))));
        assert_eq!(calls.into_inner(), ["lock", "reconcile"]);
    }

    #[test]
    fn reconciliation_is_absent_from_main() {
        assert!(
            !include_str!("main.rs").contains("hex_reconcile"),
            "main must leave Hex reconciliation to desktop startup"
        );
    }

    #[test]
    fn render_commands_bypass_interactive_locks() {
        for arg in [
            "--snap",
            "--tree",
            "--script",
            "--frames",
            "--video",
            "--strip",
            "--list-scenes",
            "--help",
        ] {
            assert!(headless_args([arg.to_owned()]));
        }
        assert!(!headless_args(["--response-times".to_owned()]));
        assert!(!headless_args([]));
    }

    #[test]
    fn tooling_only_flags_fail_fast_without_tooling() {
        let tooling_flags = [
            "--snap",
            "--tree",
            "--script",
            "--frames",
            "--video",
            "--strip",
            "--list-scenes",
            "--scene",
            "--help",
        ];
        for flag in tooling_flags {
            assert_eq!(missing_tooling_flag([flag], false), Some(flag));
            assert_eq!(missing_tooling_flag([flag], true), None);
        }
        assert_eq!(
            missing_tooling_flag(["--data-dir", "/tmp/d", "--snap", "a.png"], false),
            Some("--snap")
        );
        assert_eq!(missing_tooling_flag(["--export-chats"], false), None);
        assert_eq!(missing_tooling_flag(["--response-times"], false), None);
        assert_eq!(missing_tooling_flag([], false), None);
        assert!(!rune::tooling::flags().is_empty());
    }
}
