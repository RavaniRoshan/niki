//! Token admission before a provider request leaves the process.
//!
//! Every model request — a coder turn, a planner turn, a retry or a routed
//! decision — asks the host for a reservation before it starts and settles the
//! reservation when it ends. A host that enforces a shared budget refuses
//! before any provider call when the reservation would exceed what remains.

use niki_provider::Usage;

/// The gate every provider request passes before it is sent.
pub trait RequestAdmission: Send + Sync {
    /// Reserve tokens for one request from `role`, given the estimated input
    /// and the maximum output the request will ask for.
    ///
    /// Returns an opaque ticket that [`RequestAdmission::settle`] takes back.
    ///
    /// # Errors
    ///
    /// Returns the reason the request may not run; no provider call is made.
    fn admit(&self, role: &str, input: u64, max_output: u64) -> Result<u64, String>;

    /// Settle `ticket` with the usage the provider reported, or `None` when
    /// the request failed, was cancelled or reported no usage.
    fn settle(&self, ticket: u64, usage: Option<Usage>);
}
