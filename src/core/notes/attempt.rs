use serde::{Deserialize, Serialize};
use std::io;

/// Durable identity of a newly queued request, independent of the input revision.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(transparent)]
pub(super) struct Generation(String);

impl Generation {
    pub(super) fn new() -> io::Result<Self> {
        crate::core::device::random_id().map(Self)
    }
}
