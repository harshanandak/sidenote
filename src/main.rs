#![cfg_attr(all(windows, feature = "desktop"), windows_subsystem = "windows")]
#[cfg(all(feature = "desktop", not(test)))]
#[global_allocator]
static ALLOCATOR: procwatch::alloc::Counting = procwatch::alloc::Counting::system();
#[cfg(windows)]
mod hex_probe;
#[cfg(all(windows, test))]
mod install_hooks_tests;
#[cfg(all(test, feature = "desktop"))]
#[path = "../tests/common/mod.rs"]
mod test_paths;
#[cfg(all(test, feature = "desktop"))]
#[test]
fn default_test_paths_are_isolated_from_owner_appdata() {
    test_paths::isolate();
}
#[cfg(feature = "desktop")]
mod ui;
/// Bytes asked of the allocator, counted only in tests so
/// `ui::commit_bench_tests` can report per-frame allocation traffic without a
/// window. Wraps the system allocator; inert outside tests.
#[cfg(all(test, feature = "desktop"))]
pub(crate) mod bench_alloc {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicU64, Ordering};

    static BYTES: AtomicU64 = AtomicU64::new(0);

    pub(crate) fn allocated_bytes() -> u64 {
        BYTES.load(Ordering::Relaxed)
    }

    fn note(size: usize) {
        BYTES.fetch_add(size as u64, Ordering::Relaxed);
    }

    pub(crate) struct Counting;

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let p = unsafe { System.alloc(layout) };
            if !p.is_null() {
                note(layout.size());
            }
            p
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            let p = unsafe { System.alloc_zeroed(layout) };
            if !p.is_null() {
                note(layout.size());
            }
            p
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, old: Layout, new_size: usize) -> *mut u8 {
            let p = unsafe { System.realloc(ptr, old, new_size) };
            if !p.is_null() {
                note(new_size);
            }
            p
        }
    }
}

#[cfg(all(test, feature = "desktop"))]
#[global_allocator]
static BENCH_ALLOCATOR: bench_alloc::Counting = bench_alloc::Counting;
fn unavailable_in_stable(args: &[std::ffi::OsString]) -> Option<&str> {
    const DEV_FLAGS: &[&str] = &[
        "--server",
        "--speech-worker",
        "--speech-port",
        "--sync-control",
        "--mcp",
        "--mcp-access",
        "--mcp-port",
        "--ops",
        "--cpu-models",
        "--relay-preview-headless",
    ];
    if args
        .windows(2)
        .any(|pair| pair[0] == "--device-role" && (pair[1] == "server" || pair[1] == "hub"))
    {
        return Some("Server or hub mode");
    }
    if sidenote::service::is_serve_command(args) {
        return Some("serve");
    }
    args.iter()
        .filter_map(|arg| arg.to_str())
        .find(|arg| DEV_FLAGS.contains(arg) || (!cfg!(windows) && *arg == "--listen"))
}
fn main() {
    #[cfg(feature = "desktop")]
    let process_started = std::time::Instant::now();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let mut tool_args = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if matches!(
            arg.to_str(),
            Some("--data-dir" | "--meetings-dir" | "--peers-dir")
        ) {
            iter.next();
        } else {
            tool_args.push(arg.clone());
        }
    }
    if matches!(
        tool_args.first().and_then(|a| a.to_str()),
        Some("tools" | "tool")
    ) {
        if let Err(error) = sidenote::core::configure_paths(&args) {
            println!("{}", serde_json::json!({"error": error}));
            std::process::exit(2);
        }
        std::process::exit(sidenote::mcp::cli::run(&tool_args));
    }
    if args.iter().any(|a| a == "--self-check-recorder") {
        if sidenote::core::configure_paths(&args).is_err() {
            std::process::exit(2);
        }
        std::process::exit(sidenote::recorder::self_check_recorder(&args));
    }
    #[cfg(feature = "desktop")]
    if sidenote::desktop::startup::probe::start(&args, process_started, |key| std::env::var_os(key))
        .unwrap_or_else(|code| sidenote::desktop::startup::probe::fail(code))
    {
        sidenote::core::configure_paths(&args).unwrap_or_else(|_| {
            sidenote::desktop::startup::probe::fail("STARTUP_PROBE_INVALID_ROOTS")
        });
        sidenote::desktop::run(process_started, ui::run);
        sidenote::desktop::startup::probe::fail("STARTUP_PROBE_NATIVE_FRAME_UNAVAILABLE");
    }
    if matches!(sidenote::core::CHANNEL, sidenote::core::Channel::Stable)
        && let Some(arg) = unavailable_in_stable(&args)
    {
        eprintln!("{arg} is unavailable in Sidenote Stable.");
        std::process::exit(2);
    }
    #[cfg(target_os = "linux")]
    sidenote::platform::supervisor_entry();
    #[cfg(all(windows, feature = "idle-cpu-proof"))]
    if args.iter().any(|a| a == "--idle-cpu-proof") {
        std::process::exit(i32::from(!ui::idle_cpu_proof()));
    }
    #[cfg(any(windows, target_os = "linux"))]
    if args.iter().any(|a| a == "--routing-native") {
        std::process::exit(i32::from(
            sidenote::core::meeting_router::production::native_worker().is_err(),
        ));
    }
    if args.iter().any(|a| a == "--language-detect") {
        std::process::exit(sidenote::core::lid::run_cli(&args));
    }
    if let [flag, folder] = tool_args.as_slice()
        && flag == "--script-summary"
    {
        if sidenote::core::configure_paths(&args).is_ok()
            && let Ok(view) = sidenote::core::summary_edits::script_summary(
                &sidenote::core::state_dir(),
                std::path::Path::new(folder),
            )
        {
            println!("{view}");
            return;
        }
        std::process::exit(2);
    }
    if args.iter().any(|a| a == "--notes-engine") {
        let policy = if sidenote::core::configure_paths(&args).is_ok() {
            sidenote::core::notes::scripts_policy()
        } else {
            "settings_invalid"
        };
        println!("{policy}");
        return;
    }
    // Ask picker probe child: needs only the data folder, so it runs before updater hooks.
    #[cfg(feature = "desktop")]
    if args.iter().any(|a| a == "--discover-runners") {
        if sidenote::core::configure_paths(&args).is_err() {
            std::process::exit(2);
        }
        std::process::exit(ui::run_runner_discovery());
    }
    #[cfg(all(windows, feature = "desktop"))]
    if args.iter().any(|a| a == "--render-meeting-indicator") {
        if sidenote::core::configure_paths(&args).is_err()
            || sidenote::meeting_icon::render_synthetic().is_err()
        {
            std::process::exit(2);
        }
        return;
    }
    #[cfg(windows)]
    {
        #[cfg(feature = "desktop")]
        let update_begin = std::time::Instant::now();
        sidenote::updates::init_logging();
        velopack::VelopackApp::build()
            .set_auto_apply_on_startup(false)
            .on_after_install_fast_callback(|_| {
                if let Err(error) = sidenote::updates::after_install() {
                    sidenote::listener::log_process(&format!(
                        "after-install hook failed reason={error}"
                    ));
                    eprintln!("{error}");
                    std::process::exit(1);
                }
            })
            .on_first_run(|_| {
                let _ = sidenote::updates::after_update();
            })
            .on_after_update_fast_callback(|_| {
                if let Err(error) = sidenote::updates::after_update_fast() {
                    sidenote::listener::log_process(&format!(
                        "after-update hook failed reason={error}"
                    ));
                    eprintln!("{error}");
                    std::process::exit(1);
                }
            })
            .on_restarted(|_| sidenote::updates::restarted())
            .run();
        #[cfg(feature = "desktop")]
        let _ =
            sidenote::desktop::startup::UPDATE_TIMES.set((update_begin, std::time::Instant::now()));
    }
    #[cfg(feature = "desktop")]
    if args.iter().any(|arg| arg == "--response-times") {
        sidenote::response_time::startup(process_started);
    }
    if args.iter().any(|a| a == "--listener-isolated")
        && let Some(pair) = args
            .windows(2)
            .find(|pair| pair[0] == "--listener-localappdata")
    {
        if !std::path::Path::new(&pair[1]).is_absolute() {
            std::process::exit(2);
        }
        // The isolated task configures its own environment before any app worker starts.
        unsafe {
            std::env::set_var("LOCALAPPDATA", &pair[1]);
        }
    }
    if let Err(error) = sidenote::core::configure_paths(&args) {
        eprintln!("{error}");
        std::process::exit(2);
    }
    if args.iter().any(|a| a == "--export-chats") {
        std::process::exit(sidenote::core::chat_export::run(&args));
    }
    #[cfg(windows)]
    sidenote::updates::init_activity();
    if let Err(code) = sidenote::service::configure(&args) {
        eprintln!("{code}");
        std::process::exit(2);
    }
    if args.iter().any(|a| a == "--sync-control") {
        #[cfg(target_os = "linux")]
        std::process::exit(sidenote::sync_owner::cli());
        #[cfg(not(target_os = "linux"))]
        {
            eprintln!("SYNC_CONTROL_UNAVAILABLE_ON_PLATFORM");
            std::process::exit(2);
        }
    }
    #[cfg(target_os = "linux")]
    if args.iter().any(|a| a == "--mcp-access") {
        std::process::exit(sidenote::mcp::access::cli(&args));
    }
    if args.iter().any(|a| a == "--task-proposals") {
        std::process::exit(sidenote::core::task_proposals::cli(&args));
    }
    #[cfg(target_os = "linux")]
    if args.iter().any(|a| a == "--ops") {
        std::process::exit(sidenote::operations::cli(&args));
    }
    #[cfg(target_os = "linux")]
    if args.iter().any(|a| a == "--cpu-models") {
        std::process::exit(sidenote::server_models::cli(&args));
    }
    if !args.iter().any(|a| a == "--mcp") && sidenote::service::requested(&args) {
        std::process::exit(sidenote::service::run());
    }
    if args.iter().any(|a| a == "--mcp") {
        std::process::exit(sidenote::mcp::run());
    }
    if let Some(variant) = args.windows(2).find(|a| a[0] == "--notebook-benchmark") {
        let Some(output) = args
            .windows(2)
            .find(|a| a[0] == "--annotation-proof-output")
        else {
            std::process::exit(2)
        };
        if let Err(e) = sidenote::core::annotations::notebook::benchmark(
            std::path::Path::new(&output[1]),
            &variant[1].to_string_lossy(),
        ) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(output) = args.windows(2).find(|a| a[0] == "--notebook-live-proof") {
        if let Err(e) =
            sidenote::core::annotations::notebook::live_proof(std::path::Path::new(&output[1]))
        {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(variant) = args.windows(2).find(|a| a[0] == "--annotation-benchmark") {
        let Some(output) = args
            .windows(2)
            .find(|a| a[0] == "--annotation-proof-output")
        else {
            std::process::exit(2);
        };
        if let Err(e) = sidenote::core::annotations::generation::benchmark(
            &variant[1].to_string_lossy(),
            std::path::Path::new(&output[1]),
        ) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(model) = args.windows(2).find(|a| a[0] == "--annotation-live-proof") {
        let output = args
            .windows(2)
            .find(|a| a[0] == "--annotation-proof-output")
            .map(|a| std::path::PathBuf::from(&a[1]));
        let Some(output) = output else {
            eprintln!("Provide --annotation-proof-output for the synthetic proof.");
            std::process::exit(2);
        };
        if let Err(error) = sidenote::core::annotations::generation::live_proof(
            &model[1].to_string_lossy(),
            &output,
        ) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|a| a == "--relay-preview-headless") {
        #[cfg(any(debug_assertions, feature = "relay-qualification"))]
        std::process::exit(i32::from(
            sidenote::core::relay_preview::headless(&args).is_err(),
        ));
        #[cfg(not(any(debug_assertions, feature = "relay-qualification")))]
        std::process::exit(2);
    }
    if args.iter().any(|a| a == "--version") {
        println!("Sidenote {}", sidenote::updates::VERSION);
        return;
    }
    if args.iter().any(|a| {
        matches!(
            a.to_str(),
            Some(
                "--update-check"
                    | "--update-apply"
                    | "--update-status"
                    | "--update-window-start"
                    | "--update-probe"
            )
        )
    }) {
        std::process::exit(sidenote::updates::cli(&args));
    }
    let helper = args.iter().any(|a| {
        matches!(
            a.to_str(),
            Some(
                "--transcribe-file"
                    | "--route-one"
                    | "--route-pending"
                    | "--notes-pending"
                    | "--daily-check"
            )
        )
    });
    let _activity = if helper {
        match sidenote::updates::activity(sidenote::updates::ActivityKind::HelperCommand) {
            Ok(guard) => Some(guard),
            Err(_) => std::process::exit(2),
        }
    } else {
        None
    };
    if args.iter().any(|a| a == "--transcribe-file") {
        std::process::exit(sidenote::core::meeting_router::run_cli(&args));
    }
    if args.iter().any(|a| a == "--route-one") {
        let result = sidenote::core::meeting_router::jobs::run_one();
        if let Err(error) = &result
            && let Some(path) = args
                .windows(2)
                .find(|a| a[0] == "--router-request")
                .map(|a| std::path::PathBuf::from(&a[1]))
            && let Some(parent) = path.parent()
        {
            let _ = std::fs::write(
                parent.join("failure.json"),
                serde_json::json!({"error": error.to_string()}).to_string(),
            );
        }
        std::process::exit(i32::from(result.is_err()));
    }
    if let Some(id) = args.windows(2).find(|a| a[0] == "--enqueue-meeting") {
        let result = sidenote::core::meeting_router::jobs::enqueue(&id[1].to_string_lossy());
        std::process::exit(i32::from(result.is_err()));
    }
    if args.iter().any(|a| a == "--route-pending") {
        let result = sidenote::core::meeting_router::jobs::run_pending();
        std::process::exit(i32::from(result.is_err()));
    }
    if args.iter().any(|a| a == "--notes-pending") {
        let result = sidenote::core::notes::queue::run_pending();
        std::process::exit(i32::from(result.is_err()));
    }
    if std::env::args().any(|a| a == "--hex-engine-status") {
        std::process::exit(sidenote::hex_engine::run_status());
    }
    #[cfg(windows)]
    if std::env::args().any(|a| a == "--probe-hex") {
        std::process::exit(hex_probe::run());
    }
    if std::env::args().any(|a| a == "--daily-check") {
        std::process::exit(sidenote::core::daily_check::run_cli());
    }
    #[cfg(feature = "desktop")]
    sidenote::desktop::run(process_started, ui::run);
    #[cfg(not(feature = "desktop"))]
    {
        eprintln!("UNAVAILABLE_ON_PLATFORM");
        std::process::exit(2);
    }
}
