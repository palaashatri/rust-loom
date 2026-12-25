//! Password protection for the worker's workbook (#150). While a password is
//! set, nothing the worker writes may hold the workbook in the clear: recovery
//! is off, Save As to a Loom workbook is refused, and exports are sealed with
//! the password or refused.

use super::{Shared, WorkbookWorker};

#[cfg(test)]
#[path = "worker_protection_tests.rs"]
mod tests;

/// The password of the workbook the worker holds, if it is protected.
pub(super) fn password(shared: &Shared) -> Option<String> {
    shared.protection.lock().ok().and_then(|slot| slot.clone())
}

impl WorkbookWorker {
    /// Install (or clear) the password of the workbook the worker holds. Call
    /// after `discard_recovery` and before the replacement that installs the
    /// workbook, so no plaintext checkpoint of it can be written. No production
    /// caller exists yet: the open and set-password UI is not wired (see the
    /// #150 handoff), so only tests install a password.
    #[cfg(test)]
    pub(crate) fn set_protection(&self, password: Option<String>) {
        if let Ok(mut slot) = self.shared.protection.lock() {
            *slot = password;
        }
    }
}
