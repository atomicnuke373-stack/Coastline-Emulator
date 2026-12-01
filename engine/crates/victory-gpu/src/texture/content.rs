//! Content identity for one live staging allocation, independent of D3D12.
//!
//! A digest can suppress a copy only while it describes the bytes actually
//! accepted by staging. Read validity comes from the memory read, never from
//! whether those bytes happen to be zero.

pub(super) struct Content<H> {
    hash: Option<H>,
    filled: bool,
    retry: bool,
}

impl<H> Default for Content<H> {
    fn default() -> Self {
        Self {
            hash: None,
            filled: false,
            retry: false,
        }
    }
}

impl<H: Copy + Eq> Content<H> {
    pub(super) fn hash(&self) -> Option<H> {
        self.hash
    }

    pub(super) fn filled(&self) -> bool {
        self.filled
    }

    pub(super) fn retry_pending(&self) -> bool {
        self.retry
    }

    /// Reconsider the same bytes after a residency/layout judgement changes,
    /// without forgetting the image that is still accepted by staging.
    pub(super) fn retry(&mut self) {
        self.retry = true;
    }

    /// Apply a readable snapshot if its contents changed. `copy` must commit
    /// transactionally: false leaves the accepted bytes unchanged. In that
    /// case keep their identity and request another conversion attempt.
    pub(super) fn apply(&mut self, hash: H, readable: usize, copy: impl FnOnce() -> bool) -> bool {
        if readable == 0 || (self.hash == Some(hash) && !self.retry) {
            return false;
        }
        // Also retain retry intent if a converter unwinds before returning.
        self.retry = true;
        if !copy() {
            return false;
        }
        self.hash = Some(hash);
        self.filled = true;
        self.retry = false;
        true
    }

    /// A write-watch refresh does not hash its bytes. Forget an older hash,
    /// but retain that this allocation has contents when the copy succeeds.
    pub(super) fn watched(&mut self, readable: usize, copy: impl FnOnce() -> bool) -> bool {
        if readable == 0 {
            return false;
        }
        self.retry = true;
        if !copy() {
            return false;
        }
        self.hash = None;
        self.filled = true;
        self.retry = false;
        true
    }
}

/// Reusable CPU memory, with a hard limit on retained capacity rather than on
/// supported image size. Oversized requests release the cache, allocate only
/// their requested size, and drop it after the call (including unwinding).
/// This buffer is never submitted to a GPU and may be reused immediately.
pub(super) struct Scratch {
    bytes: Vec<u8>,
    retained_limit: usize,
}

impl Scratch {
    pub(super) const fn new(retained_limit: usize) -> Self {
        Self { bytes: Vec::new(), retained_limit }
    }

    pub(super) fn with_bytes<R>(
        &mut self,
        size: usize,
        retain: bool,
        f: impl FnOnce(&mut [u8]) -> R,
    ) -> Result<R, std::collections::TryReserveError> {
        if !retain || size > self.retained_limit {
            // Do not keep a small spare beside a potentially large request.
            self.bytes = Vec::new();
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(size)?;
            bytes.resize(size, 0);
            return Ok(f(&mut bytes));
        }
        if self.bytes.len() < size {
            self.bytes.try_reserve_exact(size - self.bytes.len())?;
            self.bytes.resize(size, 0);
        }
        // `try_reserve_exact` permits allocator rounding. Enforce the
        // retention limit on actual capacity, not just the requested length.
        if self.bytes.capacity() > self.retained_limit {
            let mut bytes = std::mem::take(&mut self.bytes);
            return Ok(f(&mut bytes[..size]));
        }
        Ok(f(&mut self.bytes[..size]))
    }

    /// Convert into private bytes, then publish all bytes in one CPU copy.
    /// `None` (or a panic) from conversion never writes to `accepted`.
    /// Zero padding on every attempt so cached bytes from another texture
    /// cannot enter upload padding or an intentionally absent mip.
    pub(super) fn commit<R>(
        &mut self,
        accepted: &mut [u8],
        retain: bool,
        convert: impl FnOnce(&mut [u8]) -> Option<R>,
    ) -> Result<Option<R>, std::collections::TryReserveError> {
        self.with_bytes(accepted.len(), retain, |candidate| {
            candidate.fill(0);
            let metadata = convert(candidate)?;
            accepted.copy_from_slice(candidate);
            Some(metadata)
        })
    }
}

/// A fixed number of workspaces. The mutex is held only for checkout/return,
/// never during conversion. Busy callers wait rather than dropping a texture
/// or allocating an extra unaccounted workspace. A lease returns its workspace
/// during unwinding, so a failed conversion cannot strand the pool.
pub(super) struct ScratchPool {
    state: std::sync::Mutex<PoolState>,
    ready: std::sync::Condvar,
    limit: usize,
    retained_per_workspace: usize,
}

struct PoolState {
    active: usize,
    idle: Vec<Scratch>,
}

impl ScratchPool {
    pub(super) const fn new(limit: usize, retained_per_workspace: usize) -> Self {
        assert!(limit > 0);
        Self {
            state: std::sync::Mutex::new(PoolState { active: 0, idle: Vec::new() }),
            ready: std::sync::Condvar::new(),
            limit,
            retained_per_workspace,
        }
    }

    pub(super) fn with_workspace<R>(&self, f: impl FnOnce(&mut Scratch) -> R) -> R {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while state.active == self.limit {
            state = self.ready.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        state.active += 1;
        let scratch = state.idle.pop().unwrap_or_else(|| Scratch::new(self.retained_per_workspace));
        drop(state);
        let mut lease = ScratchLease { pool: self, scratch: Some(scratch) };
        f(lease.scratch.as_mut().expect("live workspace lease"))
    }
}

struct ScratchLease<'a> {
    pool: &'a ScratchPool,
    scratch: Option<Scratch>,
}

impl Drop for ScratchLease<'_> {
    fn drop(&mut self) {
        let mut state = self.pool.state.lock().unwrap_or_else(|e| e.into_inner());
        state.active -= 1;
        state.idle.push(self.scratch.take().expect("workspace returned once"));
        self.pool.ready.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::{Content, Scratch, ScratchPool};

    // Use the whole tiny image as its identity so the expected contents are
    // independent of the production digest, including its collision policy.
    fn refresh(
        state: &mut Content<[u8; 4]>,
        staging: &mut [u8; 4],
        read: [u8; 4],
        readable: usize,
    ) -> bool {
        state.apply(read, readable, || {
            *staging = read;
            true
        })
    }

    #[test]
    fn valid_zero_clear_replaces_old_sparse_contents() {
        let mut state = Content::default();
        let mut staging = [0xcc; 4];
        assert!(refresh(&mut state, &mut staging, [9, 0, 7, 0], 2));
        assert!(refresh(&mut state, &mut staging, [0; 4], 2));
        assert_eq!(staging, [0; 4]);
        assert_eq!(state.hash(), Some(staging));
        assert!(!refresh(&mut state, &mut staging, [0; 4], 4));
    }

    #[test]
    fn unreadable_snapshot_preserves_contents_and_does_not_poison_the_hash() {
        let mut state = Content::default();
        let mut staging = [0xcc; 4];
        assert!(!refresh(&mut state, &mut staging, [0; 4], 0));
        assert!(!state.filled());
        assert_eq!(state.hash(), None);
        assert!(refresh(&mut state, &mut staging, [4, 3, 2, 1], 4));
        assert!(!refresh(&mut state, &mut staging, [0; 4], 0));
        assert_eq!(staging, [4, 3, 2, 1]);
        assert_eq!(state.hash(), Some(staging));
        assert!(state.filled());
        // Recommitted pages can legitimately contain the same zeros that an
        // unsuccessful read returned; they must now replace the old image.
        assert!(refresh(&mut state, &mut staging, [0; 4], 1));
        assert_eq!(staging, [0; 4]);
    }

    #[test]
    fn watched_then_hashed_refresh_uses_the_current_staging_contents() {
        let mut state = Content::default();
        let mut staging = [0; 4];
        let first = [1, 2, 3, 4];
        assert!(refresh(&mut state, &mut staging, first, 4));
        assert!(state.watched(4, || {
            staging = [8, 7, 6, 5];
            true
        }));
        assert_eq!(state.hash(), None);
        assert!(state.filled(), "unhashed is different from never filled");
        assert!(!state.watched(0, || panic!("an unreadable copy cannot change staging")));
        assert!(state.filled());
        assert!(refresh(&mut state, &mut staging, first, 4));
        assert_eq!(staging, first);
    }

    #[test]
    fn a_failed_transaction_keeps_all_accepted_bytes_and_identity_then_retries() {
        let mut state = Content::default();
        let mut scratch = Scratch::new(32);
        let mut staging = [1; 12];
        let mut residency = (1u32, [11u64, 12]);
        assert!(state.apply(1, 12, || true));
        for fail_after in 1..=3 {
            assert!(!state.apply(2, 12, || {
                let result = scratch.commit(&mut staging, true, |candidate| {
                    // Fail after one or several subresources have already
                    // changed, including after the final write.
                    for (index, subresource) in candidate.chunks_mut(4).enumerate() {
                        subresource.fill(2);
                        if index + 1 == fail_after {
                            return None;
                        }
                    }
                    Some((7, [21, 22]))
                }).unwrap();
                if let Some(next) = result {
                    residency = next;
                }
                result.is_some()
            }));
            assert_eq!(staging, [1; 12]);
            assert_eq!(residency, (1, [11, 12]));
            assert_eq!(state.hash(), Some(1));
            assert!(state.filled());
            assert!(state.retry_pending());
        }
        assert!(state.apply(2, 12, || {
            let result = scratch.commit(&mut staging, true, |candidate| {
                candidate.fill(2);
                Some((7, [21, 22]))
            }).unwrap();
            residency = result.unwrap();
            true
        }));
        assert_eq!(staging, [2; 12]);
        assert_eq!(residency, (7, [21, 22]));
        assert_eq!(state.hash(), Some(2));
        assert!(!state.retry_pending());
        assert!(!state.apply(2, 12, || panic!("accepted retry was copied twice")));
    }

    #[test]
    fn failed_watched_transaction_retains_hash_and_residency_identity() {
        let mut state = Content::default();
        let mut scratch = Scratch::new(16);
        let mut staging = [5; 8];
        assert!(state.apply(5, 8, || true));
        assert!(!state.watched(8, || {
            scratch.commit::<()>(&mut staging, true, |candidate| {
                candidate[..4].fill(9);
                None
            }).unwrap().is_some()
        }));
        assert_eq!(staging, [5; 8]);
        assert_eq!(state.hash(), Some(5));
        assert!(state.filled());
        assert!(state.retry_pending());
        assert!(state.watched(8, || {
            scratch.commit(&mut staging, true, |candidate| {
                candidate.fill(9);
                Some(())
            }).unwrap().is_some()
        }));
        assert_eq!(staging, [9; 8]);
        assert_eq!(state.hash(), None);
        assert!(state.filled());
        assert!(!state.retry_pending());
    }

    #[test]
    fn changed_judgement_retries_identical_bytes_without_forgetting_accepted_state() {
        let mut state = Content::default();
        assert!(state.apply(7, 4, || true));
        state.retry();
        assert!(!state.apply(7, 4, || false));
        assert_eq!(state.hash(), Some(7));
        assert!(state.filled());
        assert!(state.retry_pending());
        assert!(state.apply(7, 4, || true));
        assert!(!state.retry_pending());
    }

    #[test]
    fn scratch_reuses_small_allocations_and_drops_oversized_or_pressured_ones() {
        let mut scratch = Scratch::new(64);
        let first = scratch.with_bytes(32, true, |bytes| bytes.as_ptr() as usize).unwrap();
        for size in [32, 8, 16, 32] {
            assert_eq!(scratch.with_bytes(size, true, |bytes| bytes.as_ptr() as usize).unwrap(), first);
            assert!(scratch.bytes.capacity() <= 64);
        }
        scratch.with_bytes(4096, true, |bytes| bytes.fill(7)).unwrap();
        assert_eq!(scratch.bytes.capacity(), 0);
        scratch.with_bytes(32, true, |_| ()).unwrap();
        scratch.with_bytes(8, false, |_| ()).unwrap();
        assert_eq!(scratch.bytes.capacity(), 0);
    }

    #[test]
    fn scratch_allocation_failure_and_converter_panic_leave_accepted_bytes_unchanged() {
        let mut scratch = Scratch::new(64);
        let mut accepted = [3; 8];
        let mut state = Content::default();
        assert!(state.apply(3, 8, || true));
        assert!(scratch.with_bytes::<()>(usize::MAX, true, |_| panic!("allocation must fail")).is_err());
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            state.apply(9, 8, || {
                scratch.commit::<()>(&mut accepted, true, |candidate| {
                    candidate[..4].fill(9);
                    panic!("injected converter panic");
                }).unwrap().is_some()
            });
        }));
        assert!(result.is_err());
        assert_eq!(accepted, [3; 8]);
        assert_eq!(state.hash(), Some(3));
        assert!(state.filled());
        assert!(state.retry_pending());
        assert!(scratch.commit(&mut accepted, true, |candidate| {
            assert_eq!(candidate, &[0; 8]);
            candidate[0] = 4;
            Some(())
        }).unwrap().is_some());
        assert_eq!(accepted, [4, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn two_workspaces_convert_concurrently_and_a_third_waits_without_being_dropped() {
        use std::sync::{Arc, Condvar, Mutex, mpsc};
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        use std::time::Duration;

        let pool = Arc::new(ScratchPool::new(2, 32));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let (entered, receive) = mpsc::channel();
        let (attempted, attempting) = mpsc::channel();
        let mut threads = Vec::new();
        for index in 0..3 {
            let (pool, gate, active, peak) = (pool.clone(), gate.clone(), active.clone(), peak.clone());
            let (entered, attempted) = (entered.clone(), attempted.clone());
            threads.push(std::thread::spawn(move || {
                attempted.send(index).unwrap();
                pool.with_workspace(|scratch| {
                    // Oversized here: the active allocation is temporary,
                    // and must still obey the two-workspace concurrency cap.
                    scratch.with_bytes(1024, true, |bytes| {
                        let n = active.fetch_add(1, SeqCst) + 1;
                        peak.fetch_max(n, SeqCst);
                        assert!(n <= 2);
                        bytes.fill(index as u8);
                        entered.send(index).unwrap();
                        let mut open = gate.0.lock().unwrap();
                        while !*open {
                            open = gate.1.wait(open).unwrap();
                        }
                        assert!(bytes.iter().all(|&byte| byte == index as u8));
                        active.fetch_sub(1, SeqCst);
                    }).unwrap();
                });
            }));
        }
        for _ in 0..3 {
            attempting.recv_timeout(Duration::from_secs(5)).expect("all workers attempted checkout");
        }
        receive.recv_timeout(Duration::from_secs(5)).expect("first converter entered");
        receive.recv_timeout(Duration::from_secs(5)).expect("second converter entered concurrently");
        assert!(receive.recv_timeout(Duration::from_millis(50)).is_err(), "third converter exceeded the pool limit");
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        receive.recv_timeout(Duration::from_secs(5)).expect("queued converter resumed");
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(peak.load(SeqCst), 2);
        let state = pool.state.lock().unwrap();
        assert_eq!(state.active, 0);
        assert_eq!(state.idle.len(), 2);
        assert_eq!(state.idle.iter().map(|scratch| scratch.bytes.capacity()).sum::<usize>(), 0);
    }

    #[test]
    fn panic_returns_a_workspace_and_preserves_the_pool_retention_cap() {
        let pool = ScratchPool::new(2, 64);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            pool.with_workspace(|scratch| {
                let _ = scratch.with_bytes::<()>(128, true, |bytes| {
                    bytes.fill(7);
                    panic!("injected conversion panic");
                });
            });
        }));
        assert!(result.is_err());
        pool.with_workspace(|scratch| scratch.with_bytes(32, true, |bytes| bytes.fill(9)).unwrap());
        let state = pool.state.lock().unwrap();
        assert_eq!(state.active, 0);
        assert!(state.idle.iter().map(|scratch| scratch.bytes.capacity()).sum::<usize>() <= 128);
    }

    #[test]
    fn pooled_storage_starts_with_a_new_content_identity() {
        let mut staging = [3; 4];
        for image in [[0; 4], [3; 4], [0; 4]] {
            let mut state = Content::default();
            assert!(refresh(&mut state, &mut staging, image, 4));
            assert_eq!(staging, image);
            assert!(!state.apply(image, 4, || panic!("unchanged contents were recopied")));
        }
    }
}
