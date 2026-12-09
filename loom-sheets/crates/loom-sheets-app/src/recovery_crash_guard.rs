//! Crash-loop quarantine for Sheets recovery replay.
//!
//! If a recovered workbook causes the calculation worker or process to abort
//! before initial evaluation completes, the next launch detects the in-progress
//! guard for that exact payload fingerprint, restores the raw workbook without
//! auto-evaluating formulas, and lets the user edit or remove the offending cell.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub(crate) const CRASH_GUARD_FILE: &str = "recovery-replay-guard.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ReplayGuard {
    pub(crate) fingerprint: String,
    pub(crate) attempts: u32,
    pub(crate) in_progress: bool,
}

pub(crate) fn payload_fingerprint(bytes: &[u8]) -> String {
    let digest = loom_package::zip::sha256(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Record that a recovered payload is about to be evaluated. Returns `true`
/// when the previous session crashed while evaluating this exact payload.
pub(crate) fn enter_replay_guard(versioned_dir: &Path, payload: &[u8]) -> bool {
    let path = versioned_dir.join(CRASH_GUARD_FILE);
    let fp = payload_fingerprint(payload);
    let mut quarantined = false;
    let mut attempts = 1u32;
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(prev) = serde_json::from_str::<ReplayGuard>(&raw) {
            if prev.fingerprint == fp && prev.in_progress {
                quarantined = true;
                attempts = prev.attempts.saturating_add(1);
            }
        }
    }
    let next = ReplayGuard {
        fingerprint: fp,
        attempts,
        in_progress: true,
    };
    if let Ok(json) = serde_json::to_vec(&next) {
        let _ = loom_storage::atomic_write(&path, &json);
    }
    quarantined
}

/// Clear the replay guard after initial evaluation (or save/discard) succeeds.
pub(crate) fn clear_replay_guard(versioned_dir: &Path) {
    let _ = fs::remove_file(versioned_dir.join(CRASH_GUARD_FILE));
}

/// Re-arm the guard for a *new* payload (after a user edit cleared the
/// quarantine in memory) immediately before evaluating it. If that
/// evaluation crashes the process, the next launch fingerprints the edited
/// payload, finds this unfinished guard, and quarantines again — instead of
/// deleting the guard and alternating crash/no-crash launches forever.
pub(crate) fn arm_replay_guard(versioned_dir: &Path, payload: &[u8]) {
    let path = versioned_dir.join(CRASH_GUARD_FILE);
    let fp = payload_fingerprint(payload);
    let mut attempts = 1u32;
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(prev) = serde_json::from_str::<ReplayGuard>(&raw) {
            if prev.fingerprint == fp && prev.in_progress {
                attempts = prev.attempts.saturating_add(1);
            }
        }
    }
    let next = ReplayGuard {
        fingerprint: fp,
        attempts,
        in_progress: true,
    };
    if let Ok(json) = serde_json::to_vec(&next) {
        let _ = loom_storage::atomic_write(&path, &json);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_open_with_unfinished_guard_quarantines_and_clear_resets() {
        let dir =
            std::env::temp_dir().join(format!("loom_sheets_crash_guard_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let payload = b"workbook-with-bad-formula";

        assert!(!enter_replay_guard(&dir, payload));
        assert!(enter_replay_guard(&dir, payload));
        clear_replay_guard(&dir);
        assert!(!enter_replay_guard(&dir, payload));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rearming_for_edited_payload_requarantines_after_crash() {
        let dir = std::env::temp_dir().join(format!(
            "loom_sheets_crash_guard_rearm_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let original = b"workbook-with-bad-formula";
        let edited = b"edited-unrelated-cell-still-bad";

        // Launch 1 arms, crashes; launch 2 quarantines on the original payload.
        assert!(!enter_replay_guard(&dir, original));
        assert!(enter_replay_guard(&dir, original));
        // User edits an unrelated cell: in-memory quarantine clears and the
        // guard is re-armed for the edited payload before evaluation.
        arm_replay_guard(&dir, edited);
        // Crash during that evaluation (no clear): next launch must
        // quarantine on the *edited* fingerprint, not start clean.
        assert!(enter_replay_guard(&dir, edited));
        // A successful evaluation clears; the following launch starts clean.
        clear_replay_guard(&dir);
        assert!(!enter_replay_guard(&dir, edited));

        let _ = fs::remove_dir_all(&dir);
    }
}
