//! Which process trees hold only the chosen application's audio on Windows.
//!
//! Sidenote's own. Process loopback captures a process with everything it
//! started, so a tree is captured only while no other application inside it
//! plays sound: Steam is never captured together with a game it launched.

use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use super::app_sessions::{
    RunningProcess, active_session_pids, process_path, process_started, running_processes,
};

/// How often the trees are checked. Another application's sound shorter than
/// this can start and end between two checks without being noticed.
const CHECK_EVERY: Duration = Duration::from_millis(200);

/// The identity a choice is saved under: the executable's path, lowercased,
/// with version numbers in its folders replaced by `*`. Programs that share a
/// file name stay apart, and an app that updates into a new versioned folder
/// stays the same app.
pub(crate) fn app_id(path: &Path) -> String {
    let path = path.to_string_lossy().to_lowercase();
    let Some((folder, file)) = path.rsplit_once('\\') else {
        return path;
    };
    let mut id = String::new();
    let mut rest = folder;
    while let Some(start) = rest.find(|character: char| character.is_ascii_digit()) {
        id.push_str(&rest[..start]);
        let number = &rest[start..];
        let end = number
            .find(|character: char| !character.is_ascii_digit() && character != '.')
            .unwrap_or(number.len());
        let version = number[..end].trim_end_matches('.').contains('.');
        id.push_str(if version { "*" } else { &number[..end] });
        rest = &number[end..];
    }
    format!("{id}{rest}\\{file}")
}

/// The trees that held only the application's audio when they were checked,
/// or why the check could not read them.
pub(super) struct Check {
    pub(super) at: Instant,
    pub(super) roots: Result<Vec<u32>, String>,
}

/// Finds an application's trees now.
pub(super) type FindRoots = fn(&str) -> Result<Vec<u32>, String>;

/// Checks the trees every [`CHECK_EVERY`] on its own thread, and at once when
/// the returned sender sends, until that sender drops.
pub(super) fn watch(id: &str, find: FindRoots) -> (Receiver<Check>, Sender<()>) {
    let (checks, receiver) = mpsc::channel();
    let (keep, kept) = mpsc::channel::<()>();
    let id = id.to_owned();
    let _ = thread::Builder::new()
        .name("sidenote-app-watch".into())
        .spawn(move || {
            while checks.send(check(&id, find)).is_ok()
                && kept.recv_timeout(CHECK_EVERY) != Err(RecvTimeoutError::Disconnected)
            {
            }
        });
    (receiver, keep)
}

fn check(id: &str, find: FindRoots) -> Check {
    let at = Instant::now();
    Check {
        at,
        roots: find(id),
    }
}

/// The application's trees now. Returns `Err` when Windows cannot say which
/// sessions or processes are running, so persistent failures are surfaced.
pub(super) fn find_roots(id: &str) -> Result<Vec<u32>, String> {
    let playing = active_session_pids()?;
    let processes =
        running_processes().ok_or_else(|| "could not list running processes".to_owned())?;
    let file = id.rsplit('\\').next().unwrap_or(id);
    let is_app = |process: &RunningProcess| {
        process.name.to_lowercase() == file
            && process_path(process.pid).is_some_and(|path| app_id(&path) == id)
    };
    let app = processes
        .iter()
        .filter(|process| is_app(process))
        .map(|process| process.pid)
        .collect::<Vec<_>>();
    Ok(separable_roots(
        &app,
        &processes,
        &playing,
        std::process::id(),
    ))
}

/// The largest trees among `processes` that belong to the `app` pids and hold
/// no other application that is `playing`. Sidenote itself is always another
/// application, and an active pid missing from `processes` makes every tree
/// unsafe because its lineage cannot be established.
fn separable_roots(
    app: &[u32],
    processes: &[RunningProcess],
    playing: &[u32],
    own_pid: u32,
) -> Vec<u32> {
    if playing
        .iter()
        .any(|pid| !processes.iter().any(|process| process.pid == *pid))
    {
        return Vec::new();
    }
    let belongs = |pid: u32| {
        pid != own_pid
            && lineage(pid, processes)
                .find(|process| !process.name.eq_ignore_ascii_case("msedgewebview2.exe"))
                .is_some_and(|process| app.contains(&process.pid) && process.pid != own_pid)
    };
    let mixed = playing
        .iter()
        .filter(|pid| !belongs(**pid))
        .flat_map(|pid| lineage(*pid, processes))
        .map(|process| process.pid)
        .collect::<Vec<_>>();
    let separable = |pid: u32| pid != 0 && belongs(pid) && !mixed.contains(&pid);
    let mut roots = processes
        .iter()
        .map(|process| process.pid)
        .filter(|pid| {
            separable(*pid)
                && !lineage(*pid, processes)
                    .skip(1)
                    .any(|process| separable(process.pid))
        })
        .collect::<Vec<_>>();
    roots.sort_unstable();
    roots.dedup();
    roots
}

/// The process and everything above it that is still running. A process that
/// started after its child only reuses the pid of the one that launched it.
fn lineage(pid: u32, processes: &[RunningProcess]) -> impl Iterator<Item = &RunningProcess> {
    let find = move |pid: u32| processes.iter().find(|process| process.pid == pid);
    std::iter::successors(find(pid), move |child| {
        let started =
            |process: &RunningProcess| process.started.or_else(|| process_started(process.pid));
        find(child.parent).filter(|parent| {
            parent.pid != child.pid
                && started(parent)
                    .zip(started(child))
                    .is_none_or(|(parent, child)| parent <= child)
        })
    })
    .take(processes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, parent: u32, name: &str) -> RunningProcess {
        RunningProcess {
            pid,
            parent,
            name: name.into(),
            started: Some(1),
        }
    }

    const OWN: u32 = 9_000;

    #[test]
    fn a_game_playing_under_its_launcher_is_never_captured_with_it() {
        let processes = [
            process(10, 4, "steam.exe"),
            process(11, 10, "steam.exe"),
            process(12, 10, "game.exe"),
            process(13, 12, "game.exe"),
        ];
        let roots = |playing: &[u32]| separable_roots(&[10, 11], &processes, playing, OWN);
        assert_eq!(roots(&[10]), [10], "a silent game does not matter");
        assert_eq!(roots(&[10, 12]), [11], "only the part without the game");
        assert_eq!(roots(&[13]), [11], "a game's own helper counts as the game");
        assert_eq!(separable_roots(&[12, 13], &processes, &[10, 12], OWN), [12]);
    }

    #[test]
    fn an_app_is_captured_once_with_its_helpers() {
        let processes = [
            process(200, 4, "ms-teams.exe"),
            process(201, 200, "ms-teams.exe"),
            process(300, 4, "ms-teams.exe"),
            process(400, 201, "msedgewebview2.exe"),
            process(401, 400, "msedgewebview2.exe"),
            process(500, 4, "msedgewebview2.exe"),
        ];
        let app = [200, 201, 300];
        assert_eq!(
            separable_roots(&app, &processes, &[401, 500], OWN),
            [200, 300]
        );
    }

    #[test]
    fn an_app_inside_another_app_inside_itself_is_captured_once() {
        let processes = [
            process(10, 4, "code.exe"),
            process(11, 10, "cmd.exe"),
            process(12, 11, "code.exe"),
        ];
        assert_eq!(separable_roots(&[10, 12], &processes, &[12], OWN), [10]);
        assert_eq!(separable_roots(&[10, 12], &processes, &[11], OWN), [12]);
    }

    #[test]
    fn a_later_process_with_the_launchers_pid_is_not_the_parent() {
        let mut processes = [process(50, 4, "zoom.exe"), process(51, 50, "zoom.exe")];
        processes[0].started = Some(9);
        assert_eq!(separable_roots(&[50, 51], &processes, &[], OWN), [50, 51]);
        assert_eq!(separable_roots(&[50], &processes, &[51], OWN), [50]);
    }

    #[test]
    fn sidenote_is_never_captured_with_the_app_that_started_it() {
        let processes = [process(60, 4, "cmd.exe"), process(OWN, 60, "sidenote.exe")];
        assert_eq!(separable_roots(&[60], &processes, &[OWN], OWN), [0; 0]);
        assert_eq!(separable_roots(&[60], &processes, &[], OWN), [60]);
        assert_eq!(separable_roots(&[OWN], &processes, &[], OWN), [0; 0]);
    }

    #[test]
    fn an_id_is_the_path_without_folder_versions() {
        for (path, id) in [
            (
                r"C:\Program Files\WindowsApps\MSTeams_25.1.2.3_x64__8wek\ms-teams.exe",
                r"c:\program files\windowsapps\msteams_*_x64__8wek\ms-teams.exe",
            ),
            (
                r"D:\Slack\app-4.41.98\slack.exe",
                r"d:\slack\app-*\slack.exe",
            ),
            (r"C:\Games\Souls 2\Game.exe", r"c:\games\souls 2\game.exe"),
            (r"C:\a\v1.\tool1.2.exe", r"c:\a\v1.\tool1.2.exe"),
        ] {
            assert_eq!(app_id(Path::new(path)), id);
        }
    }

    #[test]
    fn an_exited_playing_process_missing_from_the_snapshot_makes_every_tree_unsafe() {
        let processes = [process(10, 4, "steam.exe")];
        assert_eq!(separable_roots(&[10], &processes, &[10, 12], OWN), [0; 0]);
        assert_eq!(separable_roots(&[10], &processes, &[10], OWN), [10]);
    }

    #[test]
    fn the_trees_are_checked_until_the_watch_is_dropped() {
        let (checks, keep) = watch("1", |id| Ok(vec![id.parse().unwrap()]));
        for _ in 0..2 {
            let check = checks.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(check.roots, Ok(vec![1]));
        }
        drop(keep);
        let until = Instant::now() + Duration::from_secs(5);
        while checks.recv_timeout(Duration::from_secs(5)).is_ok() {
            assert!(Instant::now() < until, "the watch never ended");
        }
    }
}
