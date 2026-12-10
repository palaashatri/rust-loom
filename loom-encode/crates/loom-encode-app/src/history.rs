//! Delta-based undo/redo history for the encode queue.
//!
//! Each entry stores an inverse-able patch of the job list plus the small
//! queue meta (id, name, active job, selection) on both sides, instead of a
//! full `EncodeQueue` clone per edit. Queue edits in the app are adds,
//! removes, moves, and single- or multi-job field updates; the diff in
//! [`JobPatch::between`] records only the affected jobs (a move records
//! indices only). A full replace is kept as a fallback for shapes no caller
//! produces today, so undo stays exact for any before/after pair.
//!
//! Stack-transfer semantics mirror the previous clone history: checkpoint
//! pushes onto undo (evicting the oldest entry past [`HISTORY_LIMIT`]) and
//! clears redo; undo/redo move an entry to the opposite stack. The entry
//! pushed across is re-diffed from the queue as it stands at transfer time,
//! so runtime selection drift made after an edit (which records no
//! checkpoint) is still restored exactly by the matching redo, just as the
//! whole-queue clone did. Job-list drift from outside the history (for
//! example encoder status writes while a queue runs) is not reverted for
//! jobs a patch does not touch; it previously was, as a side effect of
//! swapping whole queues.

use loom_encode_core::{EncodeJob, EncodeQueue};

pub(crate) const HISTORY_LIMIT: usize = 128;

/// Queue fields outside the job list, restored verbatim on undo/redo so a
/// patch never has to reason about selection remapping side effects.
#[derive(Debug, Clone, PartialEq)]
struct QueueMeta {
    id: String,
    name: String,
    active_job_index: usize,
    selected_job_indices: Vec<usize>,
}

impl QueueMeta {
    fn of(queue: &EncodeQueue) -> Self {
        Self {
            id: queue.id.clone(),
            name: queue.name.clone(),
            active_job_index: queue.active_job_index,
            selected_job_indices: queue.selected_job_indices.clone(),
        }
    }

    fn apply(&self, queue: &mut EncodeQueue) {
        queue.id.clone_from(&self.id);
        queue.name.clone_from(&self.name);
        queue.active_job_index = self.active_job_index;
        queue
            .selected_job_indices
            .clone_from(&self.selected_job_indices);
    }
}

#[derive(Debug, Clone, PartialEq)]
struct JobChange {
    index: usize,
    before: EncodeJob,
    after: EncodeJob,
}

#[derive(Debug, Clone, PartialEq)]
enum JobPatch {
    /// Job list unchanged (meta-only edit).
    NoChange,
    Insert {
        index: usize,
        job: EncodeJob,
    },
    Remove {
        index: usize,
        job: EncodeJob,
    },
    Move {
        from: usize,
        to: usize,
    },
    Update {
        changes: Vec<JobChange>,
    },
    Replace {
        before: Vec<EncodeJob>,
        after: Vec<EncodeJob>,
    },
}

impl JobPatch {
    fn between(before: &[EncodeJob], after: &[EncodeJob]) -> Self {
        if before == after {
            return Self::NoChange;
        }
        if after.len() == before.len() + 1 {
            return match insertion_index(before, after) {
                Some(index) => Self::Insert {
                    index,
                    job: after[index].clone(),
                },
                None => Self::replace(before, after),
            };
        }
        if before.len() == after.len() + 1 {
            return match removal_index(before, after) {
                Some(index) => Self::Remove {
                    index,
                    job: before[index].clone(),
                },
                None => Self::replace(before, after),
            };
        }
        if before.len() != after.len() {
            return Self::replace(before, after);
        }
        if let Some((from, to)) = relocation(before, after) {
            return Self::Move { from, to };
        }
        Self::Update {
            changes: before
                .iter()
                .zip(after)
                .enumerate()
                .filter_map(|(index, (before, after))| {
                    if before != after {
                        Some(JobChange {
                            index,
                            before: before.clone(),
                            after: after.clone(),
                        })
                    } else {
                        None
                    }
                })
                .collect(),
        }
    }

    fn replace(before: &[EncodeJob], after: &[EncodeJob]) -> Self {
        Self::Replace {
            before: before.to_vec(),
            after: after.to_vec(),
        }
    }

    fn apply_forward(&self, jobs: &mut Vec<EncodeJob>) {
        match self {
            Self::NoChange => {}
            Self::Insert { index, job } => {
                if *index <= jobs.len() {
                    jobs.insert(*index, job.clone());
                }
            }
            Self::Remove { index, .. } => {
                if *index < jobs.len() {
                    jobs.remove(*index);
                }
            }
            Self::Move { from, to } => move_one(jobs, *from, *to),
            Self::Update { changes } => {
                for change in changes {
                    if let Some(slot) = jobs.get_mut(change.index) {
                        *slot = change.after.clone();
                    }
                }
            }
            Self::Replace { after, .. } => jobs.clone_from(after),
        }
    }

    fn apply_reverse(&self, jobs: &mut Vec<EncodeJob>) {
        match self {
            Self::NoChange => {}
            Self::Insert { index, .. } => {
                if *index < jobs.len() {
                    jobs.remove(*index);
                }
            }
            Self::Remove { index, job } => {
                if *index <= jobs.len() {
                    jobs.insert(*index, job.clone());
                }
            }
            Self::Move { from, to } => move_one(jobs, *to, *from),
            Self::Update { changes } => {
                for change in changes {
                    if let Some(slot) = jobs.get_mut(change.index) {
                        *slot = change.before.clone();
                    }
                }
            }
            Self::Replace { before, .. } => jobs.clone_from(before),
        }
    }
}

fn move_one(jobs: &mut Vec<EncodeJob>, from: usize, to: usize) {
    if from < jobs.len() && to < jobs.len() {
        let job = jobs.remove(from);
        jobs.insert(to, job);
    }
}

/// Index at which `after` (one longer) inserts into `before`, if any.
fn insertion_index(before: &[EncodeJob], after: &[EncodeJob]) -> Option<usize> {
    let index = (0..before.len())
        .find(|&index| before[index] != after[index])
        .unwrap_or(before.len());
    (after[..index] == before[..index] && after[index + 1..] == before[index..]).then_some(index)
}

/// Index whose removal from `before` (one longer) yields `after`, if any.
fn removal_index(before: &[EncodeJob], after: &[EncodeJob]) -> Option<usize> {
    let index = (0..after.len())
        .find(|&index| before[index] != after[index])
        .unwrap_or(after.len());
    (before[..index] == after[..index] && before[index + 1..] == after[index..]).then_some(index)
}

/// `(from, to)` if `after` is `before` with one element relocated.
fn relocation(before: &[EncodeJob], after: &[EncodeJob]) -> Option<(usize, usize)> {
    let first = before
        .iter()
        .zip(after)
        .position(|(left, right)| left != right)?;
    let last = before
        .iter()
        .zip(after)
        .rposition(|(left, right)| left != right)?;
    let relocated = |from: usize, to: usize| {
        let mut shifted: Vec<&EncodeJob> = before.iter().collect();
        let job = shifted.remove(from);
        shifted.insert(to, job);
        shifted.iter().copied().eq(after.iter())
    };
    if relocated(first, last) {
        Some((first, last))
    } else if relocated(last, first) {
        Some((last, first))
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq)]
struct HistoryEntry {
    before_meta: QueueMeta,
    after_meta: QueueMeta,
    patch: JobPatch,
}

impl HistoryEntry {
    fn between(before: &EncodeQueue, after: &EncodeQueue) -> Self {
        Self {
            before_meta: QueueMeta::of(before),
            after_meta: QueueMeta::of(after),
            patch: JobPatch::between(&before.jobs, &after.jobs),
        }
    }

    fn apply_forward(&self, queue: &mut EncodeQueue) {
        self.patch.apply_forward(&mut queue.jobs);
        self.after_meta.apply(queue);
    }

    fn apply_reverse(&self, queue: &mut EncodeQueue) {
        self.patch.apply_reverse(&mut queue.jobs);
        self.before_meta.apply(queue);
    }
}

#[derive(Default)]
pub(crate) struct QueueHistory {
    undo: Vec<HistoryEntry>,
    redo: Vec<HistoryEntry>,
}

impl QueueHistory {
    /// Records the edit from `before` to `after`, evicting the oldest undo
    /// entry past [`HISTORY_LIMIT`] and clearing redo, as the previous
    /// whole-queue checkpoint did. Callers keep gating on queue digest.
    pub(crate) fn checkpoint(&mut self, before: &EncodeQueue, after: &EncodeQueue) {
        self.undo.push(HistoryEntry::between(before, after));
        if self.undo.len() > HISTORY_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub(crate) fn undo(&mut self, queue: &mut EncodeQueue) -> bool {
        let Some(entry) = self.undo.pop() else {
            return false;
        };
        let current = queue.clone();
        entry.apply_reverse(queue);
        self.redo.push(HistoryEntry::between(queue, &current));
        true
    }

    pub(crate) fn redo(&mut self, queue: &mut EncodeQueue) -> bool {
        let Some(entry) = self.redo.pop() else {
            return false;
        };
        let current = queue.clone();
        entry.apply_forward(queue);
        self.undo.push(HistoryEntry::between(&current, queue));
        true
    }

    pub(crate) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(crate) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use loom_encode_core::{EncodePreset, EncodeQueue};

    use super::{JobPatch, QueueHistory};

    fn job(index: usize) -> loom_encode_core::EncodeJob {
        loom_encode_core::EncodeJob::new(
            format!("job-{index}"),
            format!("src-{index}.mov"),
            format!("out-{index}.mp4"),
            EncodePreset::h264_1080p(),
        )
    }

    fn queue_with(jobs: Vec<loom_encode_core::EncodeJob>) -> EncodeQueue {
        let mut queue = EncodeQueue::new("test-queue", "Test Queue");
        queue.selected_job_indices = if jobs.is_empty() { Vec::new() } else { vec![0] };
        queue.jobs = jobs;
        queue
    }

    fn assert_roundtrip(before: &EncodeQueue, after: &EncodeQueue) {
        let mut history = QueueHistory::default();
        history.checkpoint(before, after);
        let mut queue = after.clone();
        assert!(history.undo(&mut queue));
        assert_eq!(queue, *before);
        assert!(history.redo(&mut queue));
        assert_eq!(queue, *after);
    }

    #[test]
    fn insert_and_remove_record_single_job_deltas() {
        let before = queue_with(vec![job(1), job(2)]);
        let mut inserted = before.clone();
        inserted.jobs.insert(1, job(9));
        let mut history = QueueHistory::default();
        history.checkpoint(&before, &inserted);
        assert!(matches!(
            history.undo.last().expect("entry").patch,
            JobPatch::Insert { index: 1, .. }
        ));
        assert_roundtrip(&before, &inserted);
        assert_roundtrip(&inserted, &before);
    }

    #[test]
    fn move_records_indices_only_and_restores_meta() {
        let mut before = queue_with(vec![job(1), job(2), job(3), job(4)]);
        before.active_job_index = 3;
        let mut after = before.clone();
        after.move_job(3, 0);
        let mut history = QueueHistory::default();
        history.checkpoint(&before, &after);
        assert!(matches!(
            history.undo.last().expect("entry").patch,
            JobPatch::Move { from: 3, to: 0 }
        ));
        assert_roundtrip(&before, &after);
        assert_roundtrip(&after, &before);
    }

    #[test]
    fn single_job_update_stores_only_the_changed_job() {
        let before = queue_with(vec![job(1), job(2), job(3)]);
        let mut after = before.clone();
        after.jobs[1].set_source_file("replacement.mov");
        let mut history = QueueHistory::default();
        history.checkpoint(&before, &after);
        match &history.undo.last().expect("entry").patch {
            JobPatch::Update { changes } => {
                assert_eq!(changes.len(), 1);
                assert_eq!(changes[0].index, 1);
            }
            patch => panic!("expected Update, got {patch:?}"),
        }
        assert_roundtrip(&before, &after);
    }

    #[test]
    fn multi_job_update_and_swap_roundtrip_exactly() {
        let before = queue_with(vec![job(1), job(2), job(3)]);
        let mut renamed = before.clone();
        renamed.jobs[0].output_file = "resolved-one.mp4".into();
        renamed.jobs[2].output_file = "resolved-two.mp4".into();
        assert_roundtrip(&before, &renamed);

        let mut swapped = before.clone();
        swapped.jobs.swap(0, 2);
        let mut history = QueueHistory::default();
        history.checkpoint(&before, &swapped);
        assert!(matches!(
            history.undo.last().expect("entry").patch,
            JobPatch::Update { .. }
        ));
        assert_roundtrip(&before, &swapped);
    }

    #[test]
    fn length_jump_falls_back_to_replace_and_roundtrips() {
        let before = queue_with(vec![job(1), job(2)]);
        let after = queue_with(vec![job(7), job(8), job(9), job(10)]);
        let mut history = QueueHistory::default();
        history.checkpoint(&before, &after);
        assert!(matches!(
            history.undo.last().expect("entry").patch,
            JobPatch::Replace { .. }
        ));
        assert_roundtrip(&before, &after);
        assert_roundtrip(&after, &before);
    }

    #[test]
    fn meta_only_checkpoint_roundtrips_selection_and_name() {
        let before = queue_with(vec![job(1), job(2)]);
        let mut after = before.clone();
        after.name = "Renamed".into();
        after.active_job_index = 1;
        after.selected_job_indices = vec![1];
        let mut history = QueueHistory::default();
        history.checkpoint(&before, &after);
        assert!(matches!(
            history.undo.last().expect("entry").patch,
            JobPatch::NoChange
        ));
        assert_roundtrip(&before, &after);
    }

    #[test]
    fn selection_drift_after_edit_is_restored_by_redo() {
        let before = queue_with(vec![job(1), job(2)]);
        let mut after = before.clone();
        after.add_job(job(3));
        let mut history = QueueHistory::default();
        history.checkpoint(&before, &after);
        let mut drifted = after.clone();
        drifted.select_job(0);
        assert!(history.undo(&mut drifted));
        assert_eq!(drifted, before);
        assert!(history.redo(&mut drifted));
        assert_eq!(drifted.active_job_index, 0);
        assert_eq!(drifted.selected_job_indices, vec![0]);
        assert_eq!(drifted.jobs.len(), 3);
    }

    #[test]
    fn empty_stacks_and_redo_clearing_match_clone_history() {
        let before = queue_with(vec![job(1)]);
        let mut after = before.clone();
        after.jobs[0].set_source_file("next.mov");
        let mut history = QueueHistory::default();
        let mut queue = after.clone();
        assert!(!history.undo(&mut queue));
        assert!(!history.redo(&mut queue));
        assert_eq!(queue, after);

        history.checkpoint(&before, &after);
        assert!(history.undo(&mut queue));
        assert_eq!(queue, before);
        let mut diverged = before.clone();
        diverged.jobs[0].set_source_file("other.mov");
        history.checkpoint(&before, &diverged);
        assert!(!history.can_redo());
        queue = diverged.clone();
        assert!(!history.redo(&mut queue));
        assert_eq!(queue, diverged);
    }

    #[test]
    fn cap_evicts_oldest_entries() {
        use super::HISTORY_LIMIT;

        let mut states = Vec::new();
        let mut current = queue_with(vec![job(1)]);
        states.push(current.clone());
        for step in 0..(HISTORY_LIMIT + 2) {
            current.jobs[0].set_source_file(format!("step-{step}.mov"));
            states.push(current.clone());
        }
        let mut history = QueueHistory::default();
        for pair in states.windows(2) {
            history.checkpoint(&pair[0], &pair[1]);
        }
        assert_eq!(history.undo.len(), HISTORY_LIMIT);
        let mut queue = current;
        for _ in 0..HISTORY_LIMIT {
            assert!(history.undo(&mut queue));
        }
        assert_eq!(queue, states[2]);
        assert!(!history.undo(&mut queue));
        assert_eq!(queue, states[2]);
        assert!(history.redo(&mut queue));
        assert_eq!(queue, states[3]);
    }
}
