//! A terminal's scrollback (`kind: pty`): its recent output in memory, numbered, for `read`.
//!
//! The PTY pump never waits for a reader: it pushes every chunk it reads here, and the oldest
//! chunks go once the kept output passes [`SCROLLBACK_BYTES`] (the newest chunk always stays).
//! A reader that falls behind continues at the oldest chunk still kept, so it sees a gap in the
//! seqs. Nothing reaches the disk: a terminal's output dies with its supervisor.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use controlroom_transcript::{Body, ExitInfo, PtyChunk, Record, unix_ms_now};
use tokio::sync::watch;

/// The output a terminal keeps for replay.
pub(crate) const SCROLLBACK_BYTES: usize = 256 * 1024;

/// One kept chunk, or the end.
enum Entry {
    Output(Vec<u8>),
    Exit(ExitInfo),
}

struct Kept {
    seq: u64,
    ts: u64,
    entry: Entry,
}

impl Kept {
    fn record(&self) -> Record {
        let body = match &self.entry {
            Entry::Output(data) => PtyChunk(data.clone()).into_body(),
            Entry::Exit(exit) => Body::Exit(*exit),
        };
        Record {
            seq: self.seq,
            ts: self.ts,
            body,
        }
    }
}

struct State {
    kept: VecDeque<Kept>,
    /// Output bytes in `kept`.
    bytes: usize,
    cap: usize,
    /// Set once the exit is kept: nothing follows it.
    closed: bool,
}

/// The recent output of a terminal, and the seq of its newest record.
pub(crate) struct Scrollback {
    state: Mutex<State>,
    last_seq: watch::Sender<u64>,
}

impl Scrollback {
    /// An empty scrollback keeping about `cap` bytes of output.
    pub(crate) fn new(cap: usize) -> Self {
        Self {
            state: Mutex::new(State {
                kept: VecDeque::new(),
                bytes: 0,
                cap,
                closed: false,
            }),
            last_seq: watch::Sender::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn keep(&self, state: &mut State, entry: Entry) {
        let seq = self.last_seq() + 1;
        state.kept.push_back(Kept {
            seq,
            ts: unix_ms_now(),
            entry,
        });
        self.last_seq.send_replace(seq);
    }

    /// Keeps a chunk of output, dropping the oldest beyond the cap. Ignored after the exit.
    pub(crate) fn push(&self, data: Vec<u8>) {
        let mut state = self.lock();
        if state.closed || data.is_empty() {
            return;
        }
        state.bytes += data.len();
        self.keep(&mut state, Entry::Output(data));
        while state.bytes > state.cap && state.kept.len() > 1 {
            if let Some(Kept {
                entry: Entry::Output(old),
                ..
            }) = state.kept.pop_front()
            {
                state.bytes -= old.len();
            }
        }
    }

    /// Keeps the exit as the last record.
    pub(crate) fn close(&self, exit: ExitInfo) {
        let mut state = self.lock();
        if !state.closed {
            state.closed = true;
            self.keep(&mut state, Entry::Exit(exit));
        }
    }

    /// Up to `max` records from `from_seq` on, or from the oldest kept one when that is later.
    pub(crate) fn since(&self, from_seq: u64, max: usize) -> Vec<Record> {
        let state = self.lock();
        let oldest = state.kept.front().map_or(0, |k| k.seq);
        let skip = usize::try_from(from_seq.saturating_sub(oldest)).unwrap_or(usize::MAX);
        state
            .kept
            .iter()
            .skip(skip)
            .take(max)
            .map(Kept::record)
            .collect()
    }

    /// The seq of the newest record (0 before the first).
    pub(crate) fn last_seq(&self) -> u64 {
        *self.last_seq.borrow()
    }

    /// Changes of [`last_seq`](Self::last_seq).
    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.last_seq.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes(records: &[Record]) -> Vec<(u64, Vec<u8>)> {
        records
            .iter()
            .filter_map(|r| PtyChunk::from_record(r).map(|c| (r.seq, c.0)))
            .collect()
    }

    #[test]
    fn keeps_the_newest_output_up_to_the_cap() {
        let scrollback = Scrollback::new(10);
        for chunk in [b"abcd".as_slice(), b"efgh", b"ijkl"] {
            scrollback.push(chunk.to_vec());
        }
        // 12 bytes: the oldest chunk went.
        assert_eq!(
            bytes(&scrollback.since(0, 10)),
            [(2, b"efgh".to_vec()), (3, b"ijkl".to_vec())]
        );
        assert_eq!(bytes(&scrollback.since(3, 10)), [(3, b"ijkl".to_vec())]);
        assert_eq!(scrollback.since(4, 10), []);
        assert_eq!(bytes(&scrollback.since(0, 1)), [(2, b"efgh".to_vec())]);
        // A chunk larger than the cap still stays, alone.
        scrollback.push(vec![b'x'; 20]);
        assert_eq!(bytes(&scrollback.since(0, 10)), [(4, vec![b'x'; 20])]);
        assert_eq!(scrollback.last_seq(), 4);
    }

    #[test]
    fn the_exit_is_the_last_record() {
        let scrollback = Scrollback::new(10);
        let mut seqs = scrollback.subscribe();
        scrollback.push(b"bye".to_vec());
        let exit = ExitInfo {
            code: Some(0),
            signal: None,
            cause: None,
        };
        scrollback.close(exit);
        scrollback.push(b"late".to_vec());
        scrollback.close(exit);
        assert!(seqs.has_changed().unwrap());
        assert_eq!(*seqs.borrow_and_update(), 2);
        let records = scrollback.since(0, 10);
        assert_eq!(records.len(), 2);
        assert_eq!(records[1].body, Body::Exit(exit));
    }
}
