//! Parallel-range ledger backfill with crash-safe resume.
//!
//! `gap_recovery_worker` (main.rs) already calls `Database::find_ledger_gaps`
//! on an interval and, before this module existed, only logged what it
//! found — nothing actually backfilled a detected gap. This module is the
//! piece that does: it partitions each gap into fixed-size chunks and runs
//! up to `concurrency` chunks at once, each one fetching and inserting its
//! ledgers through a caller-supplied `fetch_ledger` callback (the same shape
//! the RPC-integration placeholder in `indexer_loop` already sketches).
//!
//! # Why resuming after a crash doesn't need a separate bitmap table
//!
//! A naive design would track "last contiguous completed sequence" as a
//! single checkpoint value and restart from there after a crash, which is
//! exactly the behaviour the issue this module fixes complains about: a
//! crash mid-backfill re-does everything from that single checkpoint,
//! including segments that had already finished.
//!
//! `insert_ledger` already fails if a sequence is already stored, and
//! `find_ledger_gaps` already computes the true non-contiguous set of
//! missing sequences by querying what's actually in the table — so each
//! successfully inserted ledger row IS the persisted "this segment is
//! done" record. Calling `find_ledger_gaps` again after a crash (rather
//! than trusting a single last-contiguous marker) is therefore sufficient
//! to skip every segment that already finished, without maintaining a
//! second, separately-persisted bitmap that could itself drift out of sync
//! with the ledger table. `backfill_chunk` below additionally re-checks
//! `get_ledger` per sequence before fetching, so even a chunk that was
//! half-done when its worker died resumes mid-chunk rather than from its
//! own start.
//!
//! # Why chunks (not individual ledgers) are the unit of parallelism
//!
//! Ledger continuity (`parent_ledger_hash` must match the previous stored
//! ledger's hash) is a real per-ledger ordering dependency within a
//! contiguous run, so ledgers *within* one chunk are always fetched and
//! inserted strictly in order. Different chunks are safe to run
//! concurrently because they write disjoint sequence numbers and
//! `insert_ledger` rejects (rather than silently overwrites) a collision.

use crate::db::trait_::{Database, Ledger};
use anyhow::Result;
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tracing::warn;

/// Ledgers per backfill chunk. Kept well below `DEFAULT_MAX_REORG_DEPTH`-scale
/// ranges so one slow/failing chunk doesn't dominate a worker's wall-clock
/// time budget.
pub const DEFAULT_CHUNK_SIZE: u32 = 200;

/// Tracks live progress of a backfill run so it can be surfaced through
/// `/health` (and any read API that wants to flag itself as serving stale
/// data while catch-up is in progress).
#[derive(Debug, Default)]
pub struct BackfillProgress {
    total: AtomicU64,
    completed: AtomicU64,
    started_at: Mutex<Option<Instant>>,
}

impl BackfillProgress {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Marks `total` sequences as currently missing without starting a real
    /// backfill run — used by `gap_recovery_worker` to keep `/health`
    /// honest about a detected-but-not-yet-backfillable gap (no RPC
    /// fetcher is wired in yet; see `indexer_loop` in main.rs) rather than
    /// reporting `caught_up: true` while ledgers are known to be missing.
    pub fn report_known_gap_total(&self, total: u64) {
        self.total.store(total, Ordering::SeqCst);
        if total == 0 {
            self.completed.store(0, Ordering::SeqCst);
        }
    }

    fn begin(&self, total: u64) {
        self.total.store(total, Ordering::SeqCst);
        self.completed.store(0, Ordering::SeqCst);
        *self.started_at.lock().unwrap() = Some(Instant::now());
    }

    fn advance(&self, n: u64) {
        self.completed.fetch_add(n, Ordering::SeqCst);
    }

    pub fn percent_complete(&self) -> f64 {
        let total = self.total.load(Ordering::SeqCst);
        if total == 0 {
            return 100.0;
        }
        (self.completed.load(Ordering::SeqCst) as f64 / total as f64) * 100.0
    }

    /// True once every sequence known to be missing when this run started
    /// has been backfilled (or the run never found anything missing).
    pub fn is_caught_up(&self) -> bool {
        let total = self.total.load(Ordering::SeqCst);
        total == 0 || self.completed.load(Ordering::SeqCst) >= total
    }

    pub fn estimated_seconds_remaining(&self) -> Option<f64> {
        let started = (*self.started_at.lock().unwrap())?;
        let completed = self.completed.load(Ordering::SeqCst);
        if completed == 0 {
            return None;
        }
        let total = self.total.load(Ordering::SeqCst);
        let remaining = total.saturating_sub(completed);
        if remaining == 0 {
            return Some(0.0);
        }
        let elapsed = started.elapsed().as_secs_f64();
        if elapsed <= 0.0 {
            return None;
        }
        let rate = completed as f64 / elapsed;
        if rate <= 0.0 {
            return None;
        }
        Some(remaining as f64 / rate)
    }

    pub fn snapshot(&self) -> BackfillStatus {
        BackfillStatus {
            total: self.total.load(Ordering::SeqCst),
            completed: self.completed.load(Ordering::SeqCst),
            percent_complete: self.percent_complete(),
            caught_up: self.is_caught_up(),
            estimated_seconds_remaining: self.estimated_seconds_remaining(),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct BackfillStatus {
    pub total: u64,
    pub completed: u64,
    pub percent_complete: f64,
    pub caught_up: bool,
    pub estimated_seconds_remaining: Option<f64>,
}

/// Drives a parallel, resumable backfill of one or more ledger ranges.
pub struct BackfillCoordinator<F> {
    db: Arc<dyn Database>,
    concurrency: usize,
    chunk_size: u32,
    progress: Arc<BackfillProgress>,
    fetch_ledger: F,
}

impl<F, Fut> BackfillCoordinator<F>
where
    F: Fn(u32) -> Fut + Clone + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<Ledger>> + Send + 'static,
{
    pub fn new(
        db: Arc<dyn Database>,
        concurrency: usize,
        progress: Arc<BackfillProgress>,
        fetch_ledger: F,
    ) -> Self {
        Self {
            db,
            concurrency: concurrency.max(1),
            chunk_size: DEFAULT_CHUNK_SIZE,
            progress,
            fetch_ledger,
        }
    }

    #[cfg(test)]
    fn with_chunk_size(mut self, chunk_size: u32) -> Self {
        self.chunk_size = chunk_size;
        self
    }

    /// Finds every gap within `range` and backfills it, running up to
    /// `self.concurrency` chunks at once. Safe to call again after a crash
    /// (or just periodically, e.g. from `gap_recovery_worker`) — it always
    /// re-derives what's missing from `find_ledger_gaps` rather than
    /// trusting any state left over from a previous call.
    pub async fn backfill_range(&self, range: RangeInclusive<u32>) -> Result<()> {
        let gaps = self.gaps_within(range).await?;
        let total: u64 = gaps
            .iter()
            .map(|&(from, to)| u64::from(to - from) + 1)
            .sum();
        self.progress.begin(total);

        if total == 0 {
            return Ok(());
        }

        let chunks: Vec<(u32, u32)> = gaps
            .into_iter()
            .flat_map(|(from, to)| self.split_into_chunks(from, to))
            .collect();

        let semaphore = Arc::new(Semaphore::new(self.concurrency));
        let mut joinset = JoinSet::new();

        for (from, to) in chunks {
            let db = self.db.clone();
            let fetch = self.fetch_ledger.clone();
            let progress = self.progress.clone();
            let semaphore = semaphore.clone();
            joinset.spawn(async move {
                let _permit = semaphore
                    .acquire_owned()
                    .await
                    .expect("backfill semaphore should never be closed");
                if let Err(err) = backfill_chunk(db, fetch, from, to, progress).await {
                    warn!("backfill chunk {}..={} failed: {}", from, to, err);
                }
            });
        }

        while joinset.join_next().await.is_some() {}
        Ok(())
    }

    fn split_into_chunks(&self, from: u32, to: u32) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        let mut cur = from;
        loop {
            let end = cur.saturating_add(self.chunk_size - 1).min(to);
            out.push((cur, end));
            if end >= to {
                break;
            }
            cur = end + 1;
        }
        out
    }

    async fn gaps_within(&self, range: RangeInclusive<u32>) -> Result<Vec<(u32, u32)>> {
        let (lo, hi) = (*range.start(), *range.end());
        let gaps = self.db.find_ledger_gaps().await?;
        Ok(gaps
            .into_iter()
            .filter_map(|(from, to)| {
                let clamped_from = from.max(lo);
                let clamped_to = to.min(hi);
                if clamped_from <= clamped_to {
                    Some((clamped_from, clamped_to))
                } else {
                    None
                }
            })
            .collect())
    }
}

/// Fetches and inserts `from..=to` strictly in ascending order. Sequences
/// already present (because a previous, crashed run got partway through
/// this exact chunk) are skipped rather than re-fetched or re-inserted.
async fn backfill_chunk<F, Fut>(
    db: Arc<dyn Database>,
    fetch_ledger: F,
    from: u32,
    to: u32,
    progress: Arc<BackfillProgress>,
) -> Result<()>
where
    F: Fn(u32) -> Fut,
    Fut: std::future::Future<Output = Result<Ledger>>,
{
    for seq in from..=to {
        if db.get_ledger(seq).await?.is_some() {
            progress.advance(1);
            continue;
        }
        let ledger = fetch_ledger(seq).await?;
        db.insert_ledger(&ledger).await?;
        progress.advance(1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::SqliteDatabase;
    use std::collections::HashMap;
    use std::sync::atomic::AtomicU32;
    use tokio::sync::Mutex as AsyncMutex;

    fn ledger(seq: u32) -> Ledger {
        Ledger {
            sequence: seq,
            ledger_hash: format!("h-{seq}"),
            parent_ledger_hash: format!("h-{}", seq.saturating_sub(1)),
        }
    }

    async fn fresh_db() -> Arc<dyn Database> {
        Arc::new(SqliteDatabase::new("sqlite::memory:").await.unwrap())
    }

    #[tokio::test]
    async fn backfills_a_full_range_from_empty() {
        let db = fresh_db().await;
        let progress = BackfillProgress::new();
        let coordinator = BackfillCoordinator::new(db.clone(), 4, progress.clone(), |seq| async move {
            Ok(ledger(seq))
        })
        .with_chunk_size(10);

        coordinator.backfill_range(1..=50).await.unwrap();

        for seq in 1..=50 {
            assert!(db.get_ledger(seq).await.unwrap().is_some(), "missing {seq}");
        }
        assert!(db.find_ledger_gaps().await.unwrap().is_empty());
        assert!(progress.is_caught_up());
        assert_eq!(progress.percent_complete(), 100.0);
    }

    #[tokio::test]
    async fn resuming_after_a_crash_does_not_reprocess_completed_segments() {
        let db = fresh_db().await;
        // Pre-populate half the range, simulating a prior run that
        // finished these sequences before the process died.
        for seq in 1..=25 {
            db.insert_ledger(&ledger(seq)).await.unwrap();
        }

        let fetch_calls = Arc::new(AtomicU32::new(0));
        let fetch_calls_clone = fetch_calls.clone();
        let progress = BackfillProgress::new();
        let coordinator = BackfillCoordinator::new(
            db.clone(),
            3,
            progress.clone(),
            move |seq| {
                let fetch_calls = fetch_calls_clone.clone();
                async move {
                    fetch_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(ledger(seq))
                }
            },
        )
        .with_chunk_size(10);

        coordinator.backfill_range(1..=50).await.unwrap();

        for seq in 1..=50 {
            assert!(db.get_ledger(seq).await.unwrap().is_some(), "missing {seq}");
        }
        // Only the second half should have ever been fetched.
        assert_eq!(fetch_calls.load(Ordering::SeqCst), 25);
    }

    #[tokio::test]
    async fn a_worker_dying_mid_chunk_leaves_the_rest_resumable() {
        let db = fresh_db().await;
        // One worker will "crash" (return an error) partway through its
        // chunk after inserting a few ledgers; backfill_range must not
        // propagate that as a hard failure for the whole run, and a
        // second call must pick up exactly where it left off.
        let fail_after = Arc::new(AtomicU32::new(3));
        let fail_after_clone = fail_after.clone();
        let progress = BackfillProgress::new();
        let coordinator = BackfillCoordinator::new(
            db.clone(),
            1,
            progress.clone(),
            move |seq| {
                let fail_after = fail_after_clone.clone();
                async move {
                    let remaining = fail_after.fetch_sub(1, Ordering::SeqCst);
                    if remaining == 0 {
                        anyhow::bail!("simulated worker crash at seq {seq}");
                    }
                    Ok(ledger(seq))
                }
            },
        )
        .with_chunk_size(20);

        // First attempt: dies after 3 successful inserts (sequences 1..=3),
        // never reaching 4..=20 in this chunk.
        coordinator.backfill_range(1..=20).await.unwrap();
        assert!(db.get_ledger(1).await.unwrap().is_some());
        assert!(db.get_ledger(2).await.unwrap().is_some());
        assert!(db.get_ledger(3).await.unwrap().is_some());
        assert!(db.get_ledger(4).await.unwrap().is_none());

        // Second attempt (the "resume" after a restart): must skip 1..=3
        // and finish the rest.
        let fetch_calls = Arc::new(AsyncMutex::new(Vec::<u32>::new()));
        let fetch_calls_clone = fetch_calls.clone();
        let progress2 = BackfillProgress::new();
        let resumed = BackfillCoordinator::new(
            db.clone(),
            1,
            progress2.clone(),
            move |seq| {
                let fetch_calls = fetch_calls_clone.clone();
                async move {
                    fetch_calls.lock().await.push(seq);
                    Ok(ledger(seq))
                }
            },
        )
        .with_chunk_size(20);
        resumed.backfill_range(1..=20).await.unwrap();

        let fetched = fetch_calls.lock().await.clone();
        assert!(!fetched.contains(&1));
        assert!(!fetched.contains(&2));
        assert!(!fetched.contains(&3));
        assert!(fetched.contains(&20));
        assert!(db.find_ledger_gaps().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn runs_disjoint_gaps_concurrently_without_duplicate_inserts() {
        let db = fresh_db().await;
        db.insert_ledger(&ledger(10)).await.unwrap();
        // Gaps: 1..=9 and 11..=30 (10 is already stored).
        let progress = BackfillProgress::new();
        let coordinator = BackfillCoordinator::new(db.clone(), 8, progress.clone(), |seq| async move {
            Ok(ledger(seq))
        })
        .with_chunk_size(5);

        coordinator.backfill_range(1..=30).await.unwrap();

        for seq in 1..=30 {
            assert!(db.get_ledger(seq).await.unwrap().is_some(), "missing {seq}");
        }
        assert!(db.find_ledger_gaps().await.unwrap().is_empty());
    }

    #[test]
    fn estimated_seconds_remaining_is_none_before_any_progress() {
        let progress = BackfillProgress::new();
        assert_eq!(progress.estimated_seconds_remaining(), None);
    }

    #[test]
    fn snapshot_reports_caught_up_when_nothing_was_missing() {
        let progress = BackfillProgress::new();
        progress.begin(0);
        let status = progress.snapshot();
        assert!(status.caught_up);
        assert_eq!(status.percent_complete, 100.0);
    }
}
