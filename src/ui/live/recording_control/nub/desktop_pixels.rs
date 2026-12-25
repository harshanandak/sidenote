//! One process per case because Rune owns the desktop event loop.
use super::*;
use std::{sync::mpsc, thread};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, RECT},
    Graphics::Gdi::*,
    UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
};

static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

fn stage(name: &str) {
    *LAST.lock().unwrap() = name.to_owned();
    eprintln!("stage: {name}");
}

fn paused() -> Face {
    Face {
        screen: None,
        meeting: Some("fixture".into()),
        status: RecordingStatus::Paused,
        time: "0:42".into(),
        movement: MovementMode::System,
        in_captures: true,
        silent: false,
        busy: false,
        stopping: false,
        off: None,
        error: None,
        mark: Some(MarkScreen::Start),
        mark_error: None,
        question: None,
        alone: false,
        shared: false,
    }
}

fn wait(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}

unsafe extern "system" fn find(hwnd: HWND, data: LPARAM) -> i32 {
    let mut pid = 0;
    let mut rect = unsafe { std::mem::zeroed::<RECT>() };
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == std::process::id()
            && IsWindowVisible(hwnd) != 0
            && GetWindowRect(hwnd, &mut rect) != 0
            && rect.right > rect.left
            && rect.bottom > rect.top
        {
            (*(data as *mut Vec<HWND>)).push(hwnd);
        }
    }
    1
}

fn visible_window(tool: bool) -> Option<HWND> {
    let mut windows = Vec::<HWND>::new();
    assert_ne!(
        unsafe { EnumWindows(Some(find), std::ptr::addr_of_mut!(windows) as LPARAM) },
        0,
        "window enumeration failed"
    );
    let mut matches = windows.into_iter().filter(|&hwnd| {
        let style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        (style & WS_EX_TOOLWINDOW != 0) == tool
    });
    let first = matches.next();
    assert!(
        matches.next().is_none(),
        "ambiguous visible windows (tool={tool})"
    );
    first
}

fn cycle_main_window() {
    let main = visible_window(false).expect("missing visible main window");
    let flags = SWP_NOMOVE | SWP_NOSIZE;
    assert_ne!(
        unsafe { SetWindowPos(main, HWND_BOTTOM, 0, 0, 0, 0, flags | SWP_NOACTIVATE) },
        0
    );
    wait(80);
    assert_ne!(
        unsafe { SetWindowPos(main, HWND_TOP, 0, 0, 0, 0, flags) },
        0
    );
}

fn window_rect() -> Option<(RECT, u32)> {
    let hwnd = visible_window(true)?;
    let mut r = unsafe { std::mem::zeroed::<RECT>() };
    unsafe {
        assert_ne!(GetWindowRect(hwnd, &mut r), 0, "cannot read overlay bounds");
        Some((r, GetDpiForWindow(hwnd)))
    }
}

fn pointer(inside: bool) {
    let (x, y) = if inside && let Some((r, dpi)) = window_rect() {
        (r.right - (dpi / 4) as i32, (r.top + r.bottom) / 2)
    } else {
        (10, 10)
    };
    assert_ne!(unsafe { SetCursorPos(x, y) }, 0);
}

fn capture(stage: &str) -> (i32, i32, Option<u32>, Vec<u32>) {
    let bounds = window_rect();
    let (r, dpi) = bounds.unwrap_or_else(|| {
        println!("{stage}: no visible pill");
        let right = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let middle = unsafe { GetSystemMetrics(SM_CYSCREEN) } / 2;
        (
            RECT {
                left: right - 400,
                top: middle - 100,
                right,
                bottom: middle + 100,
            },
            0,
        )
    });
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    println!("{stage}: {w}x{h} dpi={dpi} scale={}%", dpi * 100 / 96);
    let mut pixels = Vec::new();
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        let memory = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(memory, bitmap);
        let copied = BitBlt(
            memory,
            0,
            0,
            w,
            h,
            screen,
            r.left,
            r.top,
            SRCCOPY | CAPTUREBLT,
        );
        if copied != 0 && !old.is_null() {
            for y in 0..h {
                for x in 0..w {
                    pixels.push(GetPixel(memory, x, y));
                }
            }
        }
        SelectObject(memory, old);
        DeleteObject(bitmap);
        DeleteDC(memory);
        ReleaseDC(std::ptr::null_mut(), screen);
    }
    assert!(!pixels.is_empty(), "{stage}: desktop capture failed");
    {
        let dir = std::path::PathBuf::from(
            std::env::var_os("SIDENOTE_PILL_IMAGES").expect("capture directory"),
        );
        std::fs::create_dir_all(&dir).unwrap();
        let rgb: Vec<u8> = pixels
            .iter()
            .flat_map(|c| {
                let [r, g, b, _] = c.to_le_bytes();
                [r, g, b]
            })
            .collect();
        image::save_buffer(
            dir.join(format!("{stage}.png")),
            &rgb,
            w as u32,
            h as u32,
            image::ColorType::Rgb8,
        )
        .unwrap();
    }
    assert!(!pixels.contains(&u32::MAX), "{stage}: invalid pixels");
    (w, h, bounds.map(|(_, dpi)| dpi), pixels)
}

fn check(name: &str, hover: bool) -> bool {
    stage(name);
    wait(700);
    let stage = name;
    let (w, h, dpi, pixels) = capture(stage);
    let dpi = dpi.unwrap_or_default();
    let px = |v: i32| (v * dpi as i32 + 48) / 96;
    let invalid_size = dpi == 0
        || (h - px(38)).abs() > 1
        || !(if hover {
            px(215)..=px(265)
        } else {
            px(68)..=px(110)
        })
        .contains(&w);
    if invalid_size {
        return false;
    }
    let pixel = |x: i32, y: i32| pixels[(y * w + x) as usize];
    let rows = (px(6)..h - px(6))
        .filter(|&y| {
            (px(16)..w - px(16))
                .filter(|&x| {
                    let c = pixel(x, y);
                    [c & 255, (c >> 8) & 255, (c >> 16) & 255]
                        .into_iter()
                        .all(|v| (18..=48).contains(&v))
                })
                .count() as i32
                > (w - px(32)) / 4
        })
        .count();
    let ink = |a: i32, b: i32| {
        (a..b)
            .map(|x| {
                (px(9)..h - px(9))
                    .filter(|&y| {
                        let c = pixel(x, y);
                        (c & 255).max((c >> 8) & 255).max((c >> 16) & 255) > 110
                    })
                    .count()
            })
            .sum::<usize>()
    };
    let centers: &[i32] = if hover {
        &[19, 66, 100, 134, 181]
    } else {
        &[16]
    };
    let icons: Vec<_> = centers
        .iter()
        .map(|&x| ink(px(x - 10), px(x + 10)))
        .collect();
    let time = ink(px(if hover { 198 } else { 36 }), w - px(9));
    println!("{stage}: background rows={rows}, icon pixels={icons:?}, time pixels={time}");
    rows as i32 >= px(22) && icons.iter().all(|&n| n >= 3) && time >= 12
}

fn exercise(nub: OverlayHandle<Nub>, mode: &str) -> bool {
    pointer(false);
    let mut ok = true;
    for round in 0..=20 {
        if round > 0 {
            stage(&format!("{mode} hide {round}"));
            nub.update(|n, _| n.turn(None));
            nub.hide();
            let (tx, rx) = mpsc::channel();
            nub.after_hidden(move |_, _| {
                let _ = tx.send(());
            });
            if let Err(error) = rx.recv_timeout(Duration::from_secs(5)) {
                capture(&format!("{mode} hide {round}"));
                panic!("hide {round}: {error}");
            }
            if mode == "window" {
                cycle_main_window();
            } else {
                wait(80);
            }
            let hidden = capture(&format!("{mode} hide {round}")).2.is_none();
            assert!(hidden, "round {round} did not hide");
        }
        stage(&format!("{mode} show {round}"));
        nub.set_exclude_from_capture(false);
        nub.update(|n, _| n.turn(Some(paused())));
        nub.show();
        if mode == "redraw" {
            wait(150);
            nub.update(|n, _| n.ticked = 0.0);
            wait(150);
            nub.update(|n, _| n.ticked = f64::NEG_INFINITY);
        }
        if round == 0 || round == 20 {
            ok &= check(&format!("{mode} show {round}"), false);
            println!(
                "surface {:?} failure {:?}",
                nub.surface_description(),
                nub.failure()
            );
            pointer(true);
            if mode == "fixed" {
                nub.resize((233.0, BAR));
            }
            ok &= check(&format!("{mode} hover {round}"), true);
            pointer(false);
            if mode == "fixed" {
                nub.resize((83.0, BAR));
            }
            ok &= check(&format!("{mode} closed {round}"), false);
        } else {
            wait(300);
            let shown = capture(&format!("{mode} show {round}")).2.is_some();
            assert!(shown, "round {round} did not show");
        }
    }
    ok
}

pub(crate) fn paused_pill() {
    stage("startup");
    thread::spawn(|| {
        wait(90_000);
        eprintln!("pill watchdog timed out at {}", LAST.lock().unwrap());
        std::process::exit(124);
    });
    let mode = std::env::var("SIDENOTE_PILL_CASE").expect("desktop case");
    let root = std::env::var_os("SIDENOTE_DATA_DIR").expect("isolated data directory");
    std::fs::create_dir_all(&root).unwrap();
    let dir = tempfile::tempdir_in(root).unwrap();
    let app = rune::App::new(rune::AppSpec::new(
        "pill pixels",
        if mode == "window" {
            (640.0, 480.0)
        } else {
            (100.0, 100.0)
        },
        || (),
        |_, _| rune::el(),
    ))
    .args(Vec::new());
    let app = if mode == "window" {
        app
    } else {
        app.windowless()
    };
    let handle = app.handle();
    let path = dir.path().join("spot.json");
    let case = mode.clone();
    let nub = handle.overlay(move || {
        let n = Nub::new(paused(), path);
        let options = match case.as_str() {
            "retain" => configured(&n, BAR, ContentSizing::Fit),
            "fixed" => configured(&n, 83.0, ContentSizing::Fixed).release_gpu_when_hidden(),
            "baseline" | "redraw" | "window" => spec(&n),
            _ => panic!("unknown case"),
        };
        (options, n)
    });
    NUB.with(|cell| assert!(cell.set(nub.clone()).is_ok()));
    let (tx, rx) = mpsc::channel();
    nub.update(move |_, _| {
        let _ = tx.send(());
    });
    stage("waiting for overlay");
    let worker = thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rx.recv_timeout(Duration::from_secs(15))
                .expect("overlay started");
            exercise(nub, &mode)
        }));
        stage("quitting");
        handle.quit();
        result.unwrap()
    });
    app.try_run().expect("Rune desktop event loop");
    assert!(worker.join().unwrap());
}

/// Changing the opacity of the entire root damages its full bounds on both transitions.
pub(super) fn draw(n: &Nub, cx: &mut rune::Cx<Nub>) -> rune::El {
    let view = bar::view(n, cx);
    if n.ticked == 0.0 && n.face.status == RecordingStatus::Paused {
        view.layer_opacity(0.9)
    } else {
        view
    }
}
