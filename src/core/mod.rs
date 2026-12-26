//! Meeting data and background work, with no Rune or other UI dependencies.
pub mod agent_instructions;
pub mod annotations;
pub(crate) mod app_log;
pub mod area_ops;
pub mod area_version;
pub mod areas;
pub mod ask;
pub mod ask_all;
pub mod ask_options;
pub mod ask_scope;
pub mod ask_session;
mod channel;
pub use channel::{CHANNEL, Channel};
pub mod asr;
pub mod chat_export;
pub mod chat_store;
pub mod check_state;
pub mod config;
pub(crate) mod corpus_watch;
pub mod engine_settings;
pub mod export;
pub(crate) mod failure;
pub mod graph;
pub mod graph_version;
pub mod growing_wav;
#[cfg(any(windows, test))]
pub(crate) mod hex_pin;
pub mod highlights;
pub mod home_rows;
pub(crate) mod idle_pass;
pub mod import;
pub mod knowledge_index;
pub mod knowledge_scope;
pub mod launch_snapshot;
pub mod lid;
pub mod meeting_completion;
pub mod meeting_delete;
pub(crate) mod meeting_evidence;
pub mod meeting_job;
pub mod meeting_parts;
pub mod meeting_router;
pub mod meeting_watch;
pub mod provider;
pub mod recognition;
pub mod recording_guard;
pub mod recording_source;
pub mod relay_preview;
pub mod retranscribe;
pub mod speaker_labels;
mod speakers;
pub use speakers::is_number_label;
#[cfg(windows)]
pub mod speech_host;
pub use config::{Capability, Config, Feature, Features};
pub mod check_v2;
pub mod daily_check;
pub mod diary;
pub mod memory;
pub mod note_catalog;
pub mod note_edit_tool;
pub mod note_pictures;
pub mod notes;
pub mod orgs;
mod paths;
pub(crate) use paths::ReadOnlyScope;
pub mod personal_notes;
pub mod project_merge;
pub mod project_meta;
pub mod prompt_library;
pub mod settle;
pub mod short_answers;
#[cfg(target_os = "linux")]
pub mod speech_jobs;
#[cfg(target_os = "linux")]
pub mod speech_sessions;
#[cfg(windows)]
pub(crate) mod tls12;
pub use paths::{
    TestScopedPaths, configure_paths, is_proof_path, restore_test_scoped_paths, scene_isolated,
    set_test_scoped_paths,
};
pub mod agent_tools;
mod device;
pub mod file_reads;
pub mod live_edit;
pub mod mcp_connect;
pub use sync_state::{EditView, mutation_generation};
mod memory_migration;
pub(crate) mod store_io;
#[cfg(target_os = "linux")]
pub use store_io::{LockProof, UiLockBudget};
pub mod summary_edits;
mod sync_state;
pub mod task_proposals;
pub mod workspace_trust;
pub use daily_check::{apply_action, company_memory, latest_check, list_checks, load_check};
pub use device::DeviceSettings;
mod grouping;
pub mod live;
mod meetings;
mod persistence;
mod runner_process;
pub mod runners;
mod search;
mod tasks;
pub mod theme_file;
mod ui_prefs;
pub use ask::{ask, ask_with_progress};
pub use grouping::*;
pub use meetings::*;
pub use persistence::*;
#[cfg(all(test, windows))]
pub(crate) use runner_process::TEST_CHILD;
pub use runner_process::run_runner;
pub use runners::{AskProgress, Runner, last_used_runner, list_runners};
pub use search::*;
pub use tasks::*;
pub use ui_prefs::{
    AppFont, DEFAULT_CORNERS, DEFAULT_LINE_HEIGHT_TENTHS, DEFAULT_SIDEBAR_WIDTH,
    DEFAULT_TEXT_SIZE_TENTHS, DarkTheme, IconLines, LightTheme, MAX_CORNERS,
    MAX_LINE_HEIGHT_TENTHS, MAX_SIDEBAR_WIDTH, MAX_TEXT_SIZE_TENTHS, MIN_CORNERS,
    MIN_LINE_HEIGHT_TENTHS, MIN_SIDEBAR_WIDTH, MIN_TEXT_SIZE_TENTHS, MemoryLayout, MovementMode,
    RowHeight, SidebarMode, TasksLayout, ThemeMode, ThemePreset, TitleFont, UiPrefs,
};

pub mod model_catalog;
mod model_catalog_data;

pub fn validation_message(error: &std::io::Error) -> Option<&str> {
    store_io::message(error)
}

pub fn io_os_code(error: &std::io::Error) -> Option<i32> {
    store_io::os_code(error)
}

pub mod companies;
pub mod people;
pub mod tasks_board;
pub mod tasks_v2;
pub use tasks_board::*;
pub use tasks_v2::*;

pub mod task_titles;

/// Reconcile transported journals without requiring a window or a Hex installation.
pub fn reconcile_service() -> bool {
    sync_state::reconcile(&state_dir()).is_empty()
}
#[cfg(any(target_os = "linux", debug_assertions, feature = "relay-qualification"))]
pub(crate) fn service_journal_revision(root: &std::path::Path) -> std::io::Result<String> {
    sync_state::ingestion_revision(root)
}

#[cfg(any(target_os = "linux", debug_assertions, feature = "relay-qualification"))]
pub(crate) fn scan_ingestion_source(
    path: &std::path::Path,
    pending: bool,
) -> (Vec<Meeting>, Vec<String>) {
    meetings::scan_in_mode(path, pending)
}
