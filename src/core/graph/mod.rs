//! People, team, membership and confirmed meeting-link registers.
pub mod merge_split;
pub mod migrate;
pub mod records;
pub mod snapshot;
pub mod split;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod undo_tests;

pub use records::*;
pub use snapshot::*;
pub use split::SplitSpec;

use super::TaskStore;
use std::{io, sync::Arc};

impl TaskStore {
    pub fn update_graph<T: GraphPayload>(
        &self,
        key: Key<T>,
        change: impl FnOnce(&mut T),
    ) -> io::Result<Store> {
        records::update_register(&self.root, GRAPH_STORE, key, change)
    }

    pub fn update_meeting_link<T: LinkPayload>(
        &self,
        key: Key<T>,
        change: impl FnOnce(&mut T),
    ) -> io::Result<Store> {
        records::update_register(&self.root, LINK_STORE, key, change)
    }

    pub fn graph_snapshot(&self) -> io::Result<Arc<GraphSnapshot>> {
        GraphSnapshot::load(&self.root)
    }
}
