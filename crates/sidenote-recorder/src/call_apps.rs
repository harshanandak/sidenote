//! Which call apps and browsers are using the microphone or playing sound.
//!
//! Adapted from Hex `src/microphone_activity.rs`, `src/microphone_activity/catalog.rs`,
//! and `src/microphone_activity/windows.rs` (MIT). Apps are matched by executable
//! name only: no window title, page address, or audio is read, and nothing is logged.

use crate::capture::app_sessions::{AudioSessions, Flow, application_pid, capturable_application};

/// A call app or browser Sidenote knows. Desktop call apps sort before
/// browsers, because a browser on the microphone may not be in a call.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CallApp {
    browser: bool,
    id: &'static str,
    name: &'static str,
}

impl CallApp {
    /// The app an executable file name belongs to, with or without `.exe`.
    pub fn from_executable(executable: &str) -> Option<Self> {
        let executable = executable.to_ascii_lowercase();
        let executable = executable.strip_suffix(".exe").unwrap_or(&executable);
        let (_, id) = EXECUTABLES.iter().find(|(known, _)| *known == executable)?;
        let (id, name, browser) = *APPS.iter().find(|(known, ..)| known == id)?;
        Some(Self { browser, id, name })
    }

    /// The identifier shared by every executable of the app, which is its
    /// macOS bundle identifier as in Hex.
    pub fn id(self) -> &'static str {
        self.id
    }

    /// The app's own name.
    pub fn name(self) -> &'static str {
        self.name
    }

    /// Whether this is a browser rather than a desktop call app.
    pub fn is_browser(self) -> bool {
        self.browser
    }

    /// Every app Sidenote knows.
    #[cfg(test)]
    pub(crate) fn every() -> impl Iterator<Item = Self> {
        APPS.iter()
            .map(|&(id, name, browser)| Self { browser, id, name })
    }
}

/// Each app's identifier, its name, and whether it is a browser.
const APPS: &[(&str, &str, bool)] = &[
    ("us.zoom.xos", "zoom.us", false),
    ("com.microsoft.teams2", "Microsoft Teams", false),
    ("com.tinyspeck.slackmacgap", "Slack", false),
    ("net.whatsapp.WhatsApp", "WhatsApp", false),
    ("com.gather.GatherV2", "Gather", false),
    ("com.hnc.Discord", "Discord", false),
    ("org.whispersystems.signal-desktop", "Signal", false),
    ("ru.keepcoder.Telegram", "Telegram", false),
    ("com.tencent.xinWeChat", "WeChat", false),
    ("jp.naver.line.mac", "LINE", false),
    ("com.webex.meetingmanager", "Webex", false),
    ("im.riot.app", "Element", false),
    ("app.tuple.app", "Tuple", false),
    ("com.ringcentral.glip", "RingCentral", false),
    ("com.electron.dialpad", "Dialpad", false),
    ("com.logmein.goto", "GoTo", false),
    ("com.electron.8x8---virtual-office", "8x8 Work", false),
    ("com.tencent.meeting", "Tencent Meeting", false),
    ("com.tencent.tencentmeeting", "VooV Meeting", false),
    ("com.electron.lark", "Feishu", false),
    ("com.larksuite.larkApp", "Lark", false),
    ("com.alibaba.DingTalkMac", "DingTalk", false),
    ("com.tencent.WeWorkMac", "WeCom", false),
    ("io.aircall.workspace", "Aircall", false),
    ("Mattermost.Desktop", "Mattermost", false),
    ("com.nextcloud.talk.mac", "Nextcloud Talk", false),
    ("com.viber.osx", "Viber", false),
    ("com.kakao.KakaoTalkMac", "KakaoTalk", false),
    ("com.vng.zalo", "Zalo", false),
    ("com.google.Chrome", "Google Chrome", true),
    ("com.brave.Browser", "Brave Browser", true),
    ("org.mozilla.firefox", "Firefox", true),
    ("com.microsoft.edgemac", "Microsoft Edge", true),
    ("com.vivaldi.Vivaldi", "Vivaldi", true),
    ("net.imput.helium", "Helium", true),
    ("app.zen-browser.zen", "Zen", true),
];

/// Windows and Linux executables, lowercase and without `.exe`, by the
/// identifier of their app.
const EXECUTABLES: &[(&str, &str)] = &[
    ("discord", "com.hnc.Discord"),
    ("discordcanary", "com.hnc.Discord"),
    ("discordptb", "com.hnc.Discord"),
    ("discord-canary", "com.hnc.Discord"),
    ("discord-ptb", "com.hnc.Discord"),
    ("com.discordapp.discord", "com.hnc.Discord"),
    ("vesktop", "com.hnc.Discord"),
    ("dev.vencord.vesktop", "com.hnc.Discord"),
    ("gather", "com.gather.GatherV2"),
    ("gatherv2", "com.gather.GatherV2"),
    ("whatsapp", "net.whatsapp.WhatsApp"),
    ("whatsapp.root", "net.whatsapp.WhatsApp"),
    ("signal", "org.whispersystems.signal-desktop"),
    ("signal-desktop", "org.whispersystems.signal-desktop"),
    ("telegram", "ru.keepcoder.Telegram"),
    ("telegram-desktop", "ru.keepcoder.Telegram"),
    ("element", "im.riot.app"),
    ("element-desktop", "im.riot.app"),
    ("webex", "com.webex.meetingmanager"),
    ("ciscocollabhost", "com.webex.meetingmanager"),
    ("webexhost", "com.webex.meetingmanager"),
    ("tuple", "app.tuple.app"),
    ("wechat", "com.tencent.xinWeChat"),
    ("weixin", "com.tencent.xinWeChat"),
    ("line", "jp.naver.line.mac"),
    ("zoom", "us.zoom.xos"),
    ("ms-teams", "com.microsoft.teams2"),
    ("teams", "com.microsoft.teams2"),
    ("teams-for-linux", "com.microsoft.teams2"),
    ("slack", "com.tinyspeck.slackmacgap"),
    ("blood-slack", "com.tinyspeck.slackmacgap"),
    ("ringcentral", "com.ringcentral.glip"),
    ("ringcentralvideo", "com.ringcentral.glip"),
    ("dialpad", "com.electron.dialpad"),
    ("goto", "com.logmein.goto"),
    ("gotomeeting", "com.logmein.goto"),
    ("g2mcomm", "com.logmein.goto"),
    ("g2mvideoconference", "com.logmein.goto"),
    ("8x8 work", "com.electron.8x8---virtual-office"),
    ("wemeetapp", "com.tencent.meeting"),
    ("wemeet", "com.tencent.meeting"),
    ("com.tencent.wemeet", "com.tencent.meeting"),
    ("voovmeetingapp", "com.tencent.tencentmeeting"),
    ("feishu", "com.electron.lark"),
    ("bytedance-feishu", "com.electron.lark"),
    ("video_conference_sdk", "com.electron.lark"),
    ("lark", "com.larksuite.larkApp"),
    ("bytedance-lark", "com.larksuite.larkApp"),
    ("dingtalk", "com.alibaba.DingTalkMac"),
    ("com.alibabainc.dingtalk", "com.alibaba.DingTalkMac"),
    ("wxwork", "com.tencent.WeWorkMac"),
    ("wxworkweb", "com.tencent.WeWorkMac"),
    ("wwlocal", "com.tencent.WeWorkMac"),
    ("aircallworkspace", "io.aircall.workspace"),
    ("aircall", "io.aircall.workspace"),
    ("mattermost", "Mattermost.Desktop"),
    ("com.mattermost.desktop", "Mattermost.Desktop"),
    ("mattermost-desktop", "Mattermost.Desktop"),
    ("mattermost-flatpak", "Mattermost.Desktop"),
    ("nextcloud talk", "com.nextcloud.talk.mac"),
    ("viber", "com.viber.osx"),
    ("com.viber.viber", "com.viber.osx"),
    ("kakaotalk", "com.kakao.KakaoTalkMac"),
    ("zalo", "com.vng.zalo"),
    ("zalocall", "com.vng.zalo"),
    ("chrome", "com.google.Chrome"),
    ("google-chrome", "com.google.Chrome"),
    ("google-chrome-stable", "com.google.Chrome"),
    ("chromium", "com.google.Chrome"),
    ("chromium-browser", "com.google.Chrome"),
    ("brave", "com.brave.Browser"),
    ("brave-browser", "com.brave.Browser"),
    ("helium", "net.imput.helium"),
    ("helium-browser", "net.imput.helium"),
    ("firefox", "org.mozilla.firefox"),
    ("firefox-bin", "org.mozilla.firefox"),
    ("firefox-esr", "org.mozilla.firefox"),
    ("zen", "app.zen-browser.zen"),
    ("zen-bin", "app.zen-browser.zen"),
    ("msedge", "com.microsoft.edgemac"),
    ("microsoft-edge", "com.microsoft.edgemac"),
    ("microsoft-edge-stable", "com.microsoft.edgemac"),
    ("vivaldi", "com.vivaldi.Vivaldi"),
    ("vivaldi-bin", "com.vivaldi.Vivaldi"),
    ("vivaldi-stable", "com.vivaldi.Vivaldi"),
    ("vivaldi-snapshot", "com.vivaldi.Vivaldi"),
];

/// The known apps using a microphone now, desktop call apps first, each once.
/// An error means the answer is unknown, never that no app is using it.
pub fn on_microphone(sessions: &impl AudioSessions) -> Result<Vec<CallApp>, String> {
    active(sessions, Flow::Microphone)
}

/// Whether `app` or one of its helpers is playing sound now. An error means
/// the answer is unknown.
pub fn is_playing(sessions: &impl AudioSessions, app: CallApp) -> Result<bool, String> {
    Ok(active(sessions, Flow::Playback)?.contains(&app))
}

/// The known apps with an active session in `flow`. Sessions are read before
/// processes, so no process is listed unless another process has a session.
/// A WebView2 helper whose host has exited belongs to no running app and is left
/// out; it is not an error.
fn active(sessions: &impl AudioSessions, flow: Flow) -> Result<Vec<CallApp>, String> {
    let own_pid = sessions.own_pid();
    let mut pids = sessions.active_pids(flow)?;
    pids.retain(|pid| *pid != own_pid);
    if pids.is_empty() {
        return Ok(Vec::new());
    }
    let mut processes = sessions.processes()?;
    let mut apps = Vec::new();
    for pid in pids {
        let resolved = application_pid(pid, &mut processes, own_pid, sessions);
        let (Ok(owner) | Err(owner)) = resolved;
        let Some(owner) = processes.iter().find(|process| process.pid == owner) else {
            return Err("an audio session's process is missing from the process list".into());
        };
        if resolved.is_err() && !capturable_application(&owner.name) {
            return Err("could not tell which app an audio session's helper belongs to".into());
        }
        if !is_recorder(&owner.name) {
            apps.extend(CallApp::from_executable(&owner.name));
        }
    }
    apps.sort_unstable();
    apps.dedup();
    Ok(apps)
}

/// Whether an executable is Sidenote, one of its helpers, or Hex, whose own
/// recording is never a call.
fn is_recorder(executable: &str) -> bool {
    let executable = executable.to_ascii_lowercase();
    let executable = executable.strip_suffix(".exe").unwrap_or(&executable);
    matches!(executable, "sidenote" | "hex") || executable.starts_with("sidenote-")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::app_sessions::RunningProcess;
    use std::cell::Cell;

    const OWN: u32 = 9_000;

    struct Fake {
        microphone: Result<Vec<u32>, String>,
        playback: Result<Vec<u32>, String>,
        processes: Result<Vec<RunningProcess>, String>,
        listings: Cell<u32>,
    }

    impl AudioSessions for Fake {
        fn active_pids(&self, flow: Flow) -> Result<Vec<u32>, String> {
            match flow {
                Flow::Microphone => self.microphone.clone(),
                Flow::Playback => self.playback.clone(),
            }
        }

        fn processes(&self) -> Result<Vec<RunningProcess>, String> {
            self.listings.set(self.listings.get() + 1);
            self.processes.clone()
        }

        fn started(&self, _pid: u32) -> Option<u64> {
            None
        }

        fn app_id(&self, _pid: u32) -> Option<String> {
            None
        }

        fn own_pid(&self) -> u32 {
            OWN
        }
    }

    /// Processes are `(pid, parent, name, started)`; a start of 0 cannot be read.
    fn fake(microphone: &[u32], playback: &[u32], processes: &[(u32, u32, &str, u64)]) -> Fake {
        let processes = processes.iter().map(|&(pid, parent, name, started)| {
            let started = (started != 0).then_some(started);
            let name = name.into();
            RunningProcess {
                pid,
                parent,
                name,
                started,
            }
        });
        Fake {
            microphone: Ok(microphone.to_vec()),
            playback: Ok(playback.to_vec()),
            processes: Ok(processes.collect()),
            listings: Cell::new(0),
        }
    }

    fn names(sessions: &Fake) -> Vec<&'static str> {
        let apps = on_microphone(sessions).unwrap();
        apps.into_iter().map(CallApp::name).collect()
    }

    #[test]
    fn executables_of_one_app_share_its_id() {
        for (id, browser, executables) in [
            ("com.microsoft.teams2", false, "ms-teams.exe|Teams.exe"),
            ("com.hnc.Discord", false, "Discord.exe|Vesktop.exe"),
            ("com.webex.meetingmanager", false, "webexhost.exe|webex"),
            ("com.logmein.goto", false, "GoTo.exe|g2mcomm.exe"),
            ("com.electron.lark", false, "Feishu.exe|bytedance-feishu"),
            ("com.larksuite.larkApp", false, "Lark.exe|bytedance-lark"),
            ("com.tinyspeck.slackmacgap", false, "slack.exe|blood-slack"),
            ("com.google.Chrome", true, "chrome.exe|chromium"),
            ("com.microsoft.edgemac", true, "msedge.exe|microsoft-edge"),
        ] {
            for executable in executables.split('|') {
                let app = CallApp::from_executable(executable).expect(executable);
                assert_eq!((app.id(), app.is_browser()), (id, browser), "{executable}");
            }
        }
    }

    #[test]
    fn every_executable_has_an_app_and_every_app_an_executable() {
        for (executable, id) in EXECUTABLES {
            let app = CallApp::from_executable(executable).expect(executable);
            assert_eq!(app.id(), *id, "{executable}");
        }
        for (id, name, _) in APPS {
            assert!(EXECUTABLES.iter().any(|(_, app)| app == id), "{name}");
        }
    }

    #[test]
    fn audio_tools_editors_and_retired_apps_are_never_call_apps() {
        for executable in "Krisp.exe|WaveLink.exe|NVIDIA Broadcast.exe|voicemeeter.exe|\
            SteelSeriesSonar.exe|Loom.exe|obs|obs64.exe|Audacity.exe|Descript.exe|Code.exe|\
            Cursor.exe|zed|steam.exe|GameBar.exe|Update.exe|electron.exe|Skype.exe|\
            msedgewebview2.exe|zoominstaller.exe|"
            .split('|')
        {
            assert_eq!(CallApp::from_executable(executable), None, "{executable}");
        }
    }

    #[test]
    fn microphone_users_are_listed_once_with_desktop_apps_first() {
        let sessions = fake(
            &[20, 10, 11, 30, 10],
            &[40],
            &[
                (10, 4, "zoom.exe", 1),
                (11, 10, "zoom.exe", 2),
                (20, 4, "chrome.exe", 1),
                (30, 4, "obs64.exe", 1),
                (40, 4, "slack.exe", 1),
            ],
        );
        assert_eq!(names(&sessions), ["zoom.us", "Google Chrome"]);
        let playing = |name| is_playing(&sessions, CallApp::from_executable(name).unwrap());
        assert_eq!(playing("slack"), Ok(true));
        assert_eq!(playing("zoom"), Ok(false));
    }

    #[test]
    fn a_helper_is_its_host_and_a_launched_app_is_itself() {
        let sessions = fake(
            &[12, 21],
            &[12],
            &[
                (3, 0, "explorer.exe", 1),
                (10, 3, "ms-teams.exe", 10),
                (11, 10, "msedgewebview2.exe", 11),
                (12, 11, "msedgewebview2.exe", 12),
                (20, 3, "chrome.exe", 10),
                (21, 20, "discord.exe", 11),
            ],
        );
        assert_eq!(names(&sessions), ["Discord", "Microsoft Teams"]);
        let teams = CallApp::from_executable("ms-teams.exe").unwrap();
        assert_eq!(is_playing(&sessions, teams), Ok(true));
    }

    #[test]
    fn a_reused_parent_pid_is_not_the_helpers_host() {
        let host = (10, 4, "ms-teams.exe", 20);
        let sessions = fake(&[11], &[], &[host, (11, 10, "msedgewebview2.exe", 10)]);
        assert!(names(&sessions).is_empty());
    }

    #[test]
    fn sidenote_and_hex_are_left_out_with_their_helpers() {
        let sessions = fake(
            &[OWN, 51, 62, 71],
            &[],
            &[
                (OWN, 4, "zoom.exe", 1),
                (51, OWN, "msedgewebview2.exe", 2),
                (61, 4, "sidenote.exe", 1),
                (62, 61, "msedgewebview2.exe", 2),
                (70, 4, "hex.exe", 1),
                (71, 70, "msedgewebview2.exe", 2),
            ],
        );
        assert!(names(&sessions).is_empty());
        for executable in "Sidenote.exe|sidenote-asr.exe|sidenote-sync-worker|Hex.exe".split('|') {
            assert!(is_recorder(executable), "{executable}");
        }
        assert!(!is_recorder("hexchat.exe"));
    }

    #[test]
    fn processes_are_listed_only_when_another_process_has_a_session() {
        for (microphone, listings) in [(&[][..], 0), (&[OWN], 0), (&[10], 1)] {
            let sessions = fake(microphone, &[], &[(10, 4, "zoom.exe", 1)]);
            assert_eq!(names(&sessions).len(), listings as usize);
            assert_eq!(sessions.listings.get(), listings);
        }
    }

    #[test]
    fn a_failed_or_partial_read_is_an_error() {
        let zoom = (10, 4, "zoom.exe", 1);
        let mut unread = fake(&[], &[], &[zoom]);
        unread.microphone = Err("no sessions".into());
        unread.playback = unread.microphone.clone();
        let mut unlisted = fake(&[10], &[10], &[]);
        unlisted.processes = Err("no processes".into());
        let missing = fake(&[10, 99], &[10, 99], &[zoom]);
        let helper = (11, 10, "msedgewebview2.exe", 0);
        let unattributed = fake(&[11], &[11], &[zoom, helper]);
        let app = CallApp::from_executable("zoom.exe").unwrap();
        for sessions in [unread, unlisted, missing, unattributed] {
            assert!(on_microphone(&sessions).is_err());
            assert!(is_playing(&sessions, app).is_err());
        }
    }

    #[test]
    fn a_child_named_like_its_app_needs_no_start_time() {
        let browser = (10, 4, "chrome.exe", 0);
        let sessions = fake(&[11], &[], &[browser, (11, 10, "chrome.exe", 0)]);
        assert_eq!(names(&sessions), ["Google Chrome"]);
    }
}
