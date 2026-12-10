//! What the search thread sends the UI, and how the UI coalesces it.

use ms_search::{Hit, SearchSummary};

/// At most this many hits are applied in one UI update, so a flood of hits
/// cannot stall a frame.
pub const MAX_BATCH_HITS: usize = 2000;

pub enum Msg {
    Hit(Hit),
    Done {
        summary: SearchSummary,
        files_truncated: bool,
    },
}

/// Everything taken from the channel in one go.
#[derive(Default)]
pub struct Batch {
    pub hits: Vec<Hit>,
    /// The summary, if it came right after these hits.
    pub done: Option<(SearchSummary, bool)>,
    /// The sender is gone (and nothing more will come).
    pub closed: bool,
}

/// Start a batch with `first` and take whatever else is already waiting, up
/// to `cap` hits, without blocking. Stops after `Done`, so hits always come
/// before the summary.
pub fn drain_batch(first: Msg, rx: &smol::channel::Receiver<Msg>, cap: usize) -> Batch {
    let mut batch = Batch::default();
    let mut next = Some(first);
    while let Some(msg) = next.take() {
        match msg {
            Msg::Hit(hit) => batch.hits.push(hit),
            Msg::Done {
                summary,
                files_truncated,
            } => {
                batch.done = Some((summary, files_truncated));
                break;
            }
        }
        if batch.hits.len() >= cap {
            break;
        }
        match rx.try_recv() {
            Ok(msg) => next = Some(msg),
            Err(smol::channel::TryRecvError::Closed) => batch.closed = true,
            Err(smol::channel::TryRecvError::Empty) => {}
        }
    }
    batch
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::prelude::v1::test;

    fn hit(line: u32) -> Hit {
        Hit {
            path: PathBuf::from("a.rs"),
            line,
            col: 1,
            line_text: String::new(),
            match_range: 0..0,
            matched: ms_search::MatchFingerprint::new(""),
        }
    }

    fn done(hits: usize) -> Msg {
        Msg::Done {
            summary: SearchSummary {
                hits,
                ..Default::default()
            },
            files_truncated: false,
        }
    }

    fn lines(b: &Batch) -> Vec<u32> {
        b.hits.iter().map(|h| h.line).collect()
    }

    fn channel(msgs: Vec<Msg>, close: bool) -> smol::channel::Receiver<Msg> {
        let (tx, rx) = smol::channel::unbounded();
        for m in msgs {
            tx.try_send(m).unwrap();
        }
        if close {
            drop(tx);
        } else {
            std::mem::forget(tx);
        }
        rx
    }

    #[test]
    fn hits_then_done_come_out_in_order_in_one_batch() {
        let rx = channel(vec![Msg::Hit(hit(2)), Msg::Hit(hit(3)), done(3)], false);
        let b = drain_batch(Msg::Hit(hit(1)), &rx, 100);
        assert_eq!(lines(&b), vec![1, 2, 3]);
        assert_eq!(b.done.as_ref().map(|d| d.0.hits), Some(3));
        assert!(!b.closed);
    }

    #[test]
    fn hits_only_leave_the_batch_open() {
        let rx = channel(vec![Msg::Hit(hit(2))], false);
        let b = drain_batch(Msg::Hit(hit(1)), &rx, 100);
        assert_eq!(lines(&b), vec![1, 2]);
        assert!(b.done.is_none() && !b.closed);
    }

    #[test]
    fn done_alone() {
        let rx = channel(vec![], false);
        let b = drain_batch(done(0), &rx, 100);
        assert!(b.hits.is_empty());
        assert_eq!(b.done.as_ref().map(|d| d.0.hits), Some(0));
    }

    #[test]
    fn a_closed_channel_without_done_is_reported() {
        let rx = channel(vec![Msg::Hit(hit(2))], true);
        let b = drain_batch(Msg::Hit(hit(1)), &rx, 100);
        assert_eq!(lines(&b), vec![1, 2]);
        assert!(b.done.is_none());
        assert!(b.closed);
    }

    #[test]
    fn a_closed_channel_after_done_is_not_an_error() {
        let rx = channel(vec![done(1)], true);
        let b = drain_batch(Msg::Hit(hit(1)), &rx, 100);
        assert!(b.done.is_some());
    }

    #[test]
    fn a_batch_is_capped_and_the_rest_stays_queued() {
        let rx = channel(vec![Msg::Hit(hit(2)), Msg::Hit(hit(3)), done(3)], false);
        let b = drain_batch(Msg::Hit(hit(1)), &rx, 2);
        assert_eq!(lines(&b), vec![1, 2]);
        assert!(b.done.is_none());
        let b = drain_batch(rx.try_recv().unwrap(), &rx, 2);
        assert_eq!(lines(&b), vec![3]);
        assert!(b.done.is_some());
    }

    #[test]
    fn done_is_never_before_its_hits_even_at_the_cap() {
        // Cap reached exactly at the last hit: Done stays queued for the
        // next batch, never applied ahead of a hit.
        let rx = channel(vec![Msg::Hit(hit(2)), done(2)], false);
        let b = drain_batch(Msg::Hit(hit(1)), &rx, 2);
        assert_eq!(lines(&b), vec![1, 2]);
        assert!(b.done.is_none());
        assert!(matches!(rx.try_recv(), Ok(Msg::Done { .. })));
    }
}
