//! Hooks for reconciling a Sidenote recording that ends in Hex.

use super::State;
use std::time::Instant;

/// `State::hex` already holds the accepted status result and the connection state
/// derived from it. `sent` is the sample's request time used by the status pipeline.
/// Any pending local Stop still owns its completion, including when the accepted
/// sample came from a Stop check. This hook runs before the legacy live phase update.
pub(super) fn reconcile_accepted_status(_state: &mut State, _sent: Instant) {}

/// Whether the reconciler owns the current recording's end transition.
/// `live_sync` also runs on scans between status samples, so it checks ownership
/// independently of status delivery. Ownership only gates the legacy `live_stopped`
/// branch there. That branch stays eligible until reconciliation is implemented.
pub(super) fn owns_recording(_state: &State) -> bool {
    false
}
