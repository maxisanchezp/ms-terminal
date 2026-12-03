//! Pure decisions about the file on disk versus what the editor last knew.
//!
//! `DiskState` (mtime + length) alone misses a same-length rewrite within one
//! mtime tick, and flags a `touch` as a change. When both sides carry a hash
//! of the file's bytes the hash decides; `DiskState` is the fallback for
//! files too large to hash.

use ms_files::{DiskState, Observed};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskEvent {
    Unchanged,
    ChangedClean,
    ChangedDirty,
    Deleted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveDecision {
    Write,
    ConfirmOverwrite,
}

/// What a watcher event means for a buffer whose last known disk state is
/// `before`. `now` is `None` when the file is gone.
pub fn on_disk_change(dirty: bool, before: &DiskState, now: Option<DiskState>) -> DiskEvent {
    match now {
        None => DiskEvent::Deleted,
        Some(now) if !before.differs(&now) => DiskEvent::Unchanged,
        Some(_) if dirty => DiskEvent::ChangedDirty,
        Some(_) => DiskEvent::ChangedClean,
    }
}

/// Whether saving over `now` needs the user's consent: the file changed since
/// it was loaded or last saved. A missing file is simply re-created.
pub fn save_decision(before: &DiskState, now: Option<&DiskState>) -> SaveDecision {
    match now {
        Some(now) if before.differs(now) => SaveDecision::ConfirmOverwrite,
        _ => SaveDecision::Write,
    }
}

/// [`on_disk_change`] with the byte hashes: when both are known they decide,
/// whatever the metadata says.
pub fn observed_event(
    dirty: bool,
    before: &DiskState,
    before_hash: Option<u64>,
    now: Option<&Observed>,
) -> DiskEvent {
    let Some(now) = now else {
        return DiskEvent::Deleted;
    };
    match (before_hash, now.hash) {
        (Some(known), Some(seen)) if known == seen => DiskEvent::Unchanged,
        (Some(_), Some(_)) if dirty => DiskEvent::ChangedDirty,
        (Some(_), Some(_)) => DiskEvent::ChangedClean,
        _ => on_disk_change(dirty, before, Some(now.state)),
    }
}

/// [`save_decision`] with the byte hashes.
pub fn observed_save_decision(
    before: &DiskState,
    before_hash: Option<u64>,
    now: Option<&Observed>,
) -> SaveDecision {
    let Some(now) = now else {
        return SaveDecision::Write;
    };
    match (before_hash, now.hash) {
        (Some(known), Some(seen)) if known == seen => SaveDecision::Write,
        (Some(_), Some(_)) => SaveDecision::ConfirmOverwrite,
        _ => save_decision(before, Some(&now.state)),
    }
}

/// What to do with a finished background probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Apply,
    Drop,
}

/// Bookkeeping that keeps stale disk reads from being applied. A probe's
/// answer is only good if nothing newer started, and no save began or ran
/// since it was launched; a dropped answer is made up for by a re-probe once
/// saving ends (`take_recheck`).
#[derive(Debug, Default)]
pub struct ProbeGate {
    generation: u64,
    save_epoch: u64,
    saving: bool,
    recheck: bool,
}

impl ProbeGate {
    /// A watcher event wants a probe. False while saving: it is remembered
    /// and run after the save.
    pub fn on_event(&mut self) -> bool {
        if self.saving {
            self.recheck = true;
            false
        } else {
            true
        }
    }

    /// Start a probe; returns its ticket.
    pub fn begin_probe(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    pub fn verdict(&mut self, ticket: u64) -> Verdict {
        if self.saving {
            self.recheck = true;
            Verdict::Drop
        } else if ticket != self.generation {
            Verdict::Drop
        } else {
            Verdict::Apply
        }
    }

    /// A save (or its overwrite confirmation) starts: older reads are stale,
    /// and whatever they saw must be looked at again afterwards.
    pub fn save_started(&mut self) {
        self.generation += 1;
        self.save_epoch += 1;
        self.saving = true;
        self.recheck = true;
    }

    pub fn save_finished(&mut self) {
        self.saving = false;
    }

    /// Ticket for a user-requested reload; it dies if any save starts.
    pub fn begin_reload(&self) -> u64 {
        self.save_epoch
    }

    pub fn reload_valid(&self, ticket: u64) -> bool {
        !self.saving && ticket == self.save_epoch
    }

    pub fn take_recheck(&mut self) -> bool {
        std::mem::take(&mut self.recheck)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn st(secs: u64, len: u64) -> DiskState {
        DiskState {
            mtime: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(secs)),
            len,
        }
    }

    fn obs(state: DiskState, hash: Option<u64>) -> Observed {
        Observed { state, hash }
    }

    #[test]
    fn unchanged_when_same_state() {
        assert_eq!(
            on_disk_change(false, &st(1, 3), Some(st(1, 3))),
            DiskEvent::Unchanged
        );
        assert_eq!(
            on_disk_change(true, &st(1, 3), Some(st(1, 3))),
            DiskEvent::Unchanged
        );
    }

    #[test]
    fn clean_buffer_follows_disk() {
        assert_eq!(
            on_disk_change(false, &st(1, 3), Some(st(1, 4))),
            DiskEvent::ChangedClean
        );
    }

    #[test]
    fn dirty_buffer_gets_banner() {
        assert_eq!(
            on_disk_change(true, &st(1, 3), Some(st(1, 4))),
            DiskEvent::ChangedDirty
        );
    }

    #[test]
    fn deleted_detected() {
        assert_eq!(on_disk_change(false, &st(1, 3), None), DiskEvent::Deleted);
        assert_eq!(on_disk_change(true, &st(1, 3), None), DiskEvent::Deleted);
    }

    #[test]
    fn save_over_newer_disk_asks() {
        assert_eq!(
            save_decision(&st(1, 3), Some(&st(2, 3))),
            SaveDecision::ConfirmOverwrite
        );
        assert_eq!(
            save_decision(&st(1, 3), Some(&st(1, 4))),
            SaveDecision::ConfirmOverwrite
        );
        assert_eq!(
            save_decision(&st(1, 3), Some(&st(1, 3))),
            SaveDecision::Write
        );
        assert_eq!(save_decision(&st(1, 3), None), SaveDecision::Write);
    }

    #[test]
    fn same_len_and_mtime_but_different_bytes_is_a_change() {
        let s = st(1, 3);
        assert_eq!(
            observed_event(false, &s, Some(10), Some(&obs(s, Some(11)))),
            DiskEvent::ChangedClean
        );
        assert_eq!(
            observed_event(true, &s, Some(10), Some(&obs(s, Some(11)))),
            DiskEvent::ChangedDirty
        );
        assert_eq!(
            observed_save_decision(&s, Some(10), Some(&obs(s, Some(11)))),
            SaveDecision::ConfirmOverwrite
        );
    }

    #[test]
    fn touch_only_is_unchanged() {
        let before = st(1, 3);
        let touched = obs(st(9, 3), Some(10));
        assert_eq!(
            observed_event(false, &before, Some(10), Some(&touched)),
            DiskEvent::Unchanged
        );
        assert_eq!(
            observed_event(true, &before, Some(10), Some(&touched)),
            DiskEvent::Unchanged
        );
        assert_eq!(
            observed_save_decision(&before, Some(10), Some(&touched)),
            SaveDecision::Write
        );
    }

    #[test]
    fn unknown_hash_falls_back_to_disk_state() {
        let before = st(1, 3);
        // Too large to hash now.
        assert_eq!(
            observed_event(false, &before, Some(10), Some(&obs(st(2, 3), None))),
            DiskEvent::ChangedClean
        );
        assert_eq!(
            observed_event(false, &before, Some(10), Some(&obs(st(1, 3), None))),
            DiskEvent::Unchanged
        );
        // Nothing to compare against.
        assert_eq!(
            observed_save_decision(&before, None, Some(&obs(st(2, 3), Some(5)))),
            SaveDecision::ConfirmOverwrite
        );
    }

    #[test]
    fn missing_file_is_deleted_and_saves_freely() {
        assert_eq!(
            observed_event(true, &st(1, 3), Some(1), None),
            DiskEvent::Deleted
        );
        assert_eq!(
            observed_save_decision(&st(1, 3), Some(1), None),
            SaveDecision::Write
        );
    }

    #[test]
    fn probe_started_before_a_save_is_dropped_and_rechecked() {
        let mut g = ProbeGate::default();
        assert!(g.on_event());
        let t = g.begin_probe();
        g.save_started();
        g.save_finished();
        assert_eq!(g.verdict(t), Verdict::Drop);
        assert!(g.take_recheck());
        assert!(!g.take_recheck());
    }

    #[test]
    fn probe_finishing_during_a_save_is_dropped_and_rechecked() {
        let mut g = ProbeGate::default();
        let t = g.begin_probe();
        g.save_started();
        assert_eq!(g.verdict(t), Verdict::Drop);
        assert!(g.take_recheck());
    }

    #[test]
    fn fresh_probe_after_a_save_applies() {
        let mut g = ProbeGate::default();
        g.save_started();
        g.save_finished();
        assert!(g.take_recheck());
        let t = g.begin_probe();
        assert_eq!(g.verdict(t), Verdict::Apply);
    }

    #[test]
    fn newer_probe_supersedes_older() {
        let mut g = ProbeGate::default();
        let old = g.begin_probe();
        let new = g.begin_probe();
        assert_eq!(g.verdict(old), Verdict::Drop);
        assert_eq!(g.verdict(new), Verdict::Apply);
    }

    #[test]
    fn event_during_a_save_is_deferred() {
        let mut g = ProbeGate::default();
        g.save_started();
        assert!(!g.on_event());
        g.save_finished();
        assert!(g.take_recheck());
    }

    #[test]
    fn reload_dies_when_a_save_starts_after_the_click() {
        let mut g = ProbeGate::default();
        let r = g.begin_reload();
        assert!(g.reload_valid(r));
        g.save_started();
        g.save_finished();
        assert!(!g.reload_valid(r));
        assert!(g.reload_valid(g.begin_reload()));
    }

    #[test]
    fn reload_survives_watcher_probes() {
        let mut g = ProbeGate::default();
        let r = g.begin_reload();
        g.begin_probe();
        assert!(g.reload_valid(r));
    }

    #[test]
    fn reload_is_invalid_while_saving() {
        let mut g = ProbeGate::default();
        g.save_started();
        let r = g.begin_reload();
        assert!(!g.reload_valid(r));
    }
}
