#[cfg(windows)]
#[path = "updates_windows.rs"]
mod implementation;
#[cfg(not(windows))]
#[path = "updates_unix.rs"]
mod implementation;
#[cfg(windows)]
pub(crate) use implementation::verify_sha256;
pub use implementation::*;

#[derive(Clone, Copy)]
#[cfg_attr(windows, derive(serde::Serialize, serde::Deserialize))]
pub enum ActivityKind {
    Ask,
    NotesCatchUp,
    NotesEnqueue,
    NotesWorker,
    RoutingEnqueue,
    RoutingWorker,
    ListenerCatchUp,
    ListenerPipeline,
    AgentMemoryProposal,
    DailyCheck,
    Runner,
    HelperCommand,
}

pub const CONFIRMATION_TARGET: &str = "update-confirmation.json";
