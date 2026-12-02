//! Share a GPU mapping barrier between allocations already made before
//! that barrier's submission. Allocations arriving while it runs wait
//! for the next barrier.

use std::sync::{Arc, Condvar, Mutex, OnceLock};

struct State<T> {
    pending: Option<Arc<OnceLock<T>>>,
    submitting: bool,
}

struct Queue<T> {
    state: Mutex<State<T>>,
    changed: Condvar,
}

impl<T: Clone> Queue<T> {
    const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                pending: None,
                submitting: false,
            }),
            changed: Condvar::new(),
        }
    }

    fn request(&self) -> Arc<OnceLock<T>> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .get_or_insert_with(|| Arc::new(OnceLock::new()))
            .clone()
    }

    fn wait(&self, ticket: Arc<OnceLock<T>>, probe: impl FnOnce() -> T) -> T {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(result) = ticket.get() {
                return result.clone();
            }
            if !state.submitting {
                // Detach this batch before submitting GPU work. Any request
                // made after this point needs a later probe even if this one
                // has only just reached the driver.
                let batch = state.pending.take().expect("a request is queued");
                debug_assert!(Arc::ptr_eq(&batch, &ticket));
                state.submitting = true;
                drop(state);
                let result = probe();
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let _ = batch.set(result.clone());
                state.submitting = false;
                self.changed.notify_all();
                return result;
            }
            state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
        }
    }
}

pub(super) fn confirm(
    probe: impl FnOnce() -> windows::core::Result<()>,
) -> windows::core::Result<()> {
    static ON: OnceLock<bool> = OnceLock::new();
    static QUEUE: Queue<windows::core::Result<()>> = Queue::new();
    if *ON.get_or_init(|| std::env::var_os("VICTORY_BATCH_MAPPINGS").is_none_or(|v| v != "0")) {
        QUEUE.wait(QUEUE.request(), probe)
    } else {
        probe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    use std::sync::mpsc;

    #[test]
    fn allocations_during_a_probe_share_only_the_following_barrier() {
        let queue = Queue::new();
        let calls = AtomicUsize::new(0);
        let (started, first_started) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let first = queue.request();
        std::thread::scope(|s| {
            let (q, count) = (&queue, &calls);
            let first = s.spawn(move || {
                q.wait(first, || {
                    count.fetch_add(1, Relaxed);
                    started.send(()).unwrap();
                    released.recv().unwrap();
                    Ok(1)
                })
            });
            first_started.recv().unwrap();
            let next: Vec<_> = (0..24).map(|_| queue.request()).collect();
            assert!(next.windows(2).all(|pair| Arc::ptr_eq(&pair[0], &pair[1])));
            assert!(next[0].get().is_none());
            let rest: Vec<_> = next
                .into_iter()
                .map(|ticket| {
                    s.spawn(move || {
                        q.wait(ticket, || {
                            count.fetch_add(1, Relaxed);
                            Err("failed barrier")
                        })
                    })
                })
                .collect();
            release.send(()).unwrap();
            assert_eq!(first.join().unwrap(), Ok(1));
            for waiter in rest {
                assert_eq!(waiter.join().unwrap(), Err("failed barrier"));
            }
        });
        assert_eq!(calls.load(Relaxed), 2);
        assert_eq!(queue.wait(queue.request(), || Ok(3)), Ok(3));
    }

    #[test]
    #[ignore = "explicit concurrent D3D12 allocation and readback fixture"]
    fn buffers_are_gpu_ready_after_concurrent_mapping_requests() {
        use crate::host::{MAPPED, host, transition, wait_resident};
        use std::sync::Barrier;
        use windows::Win32::Graphics::Direct3D12::*;

        assert!(
            wait_resident(),
            "the fixture needs the ordinary residency barrier"
        );
        let host = host().expect("the fixture requires a D3D12 device");
        const THREADS: usize = 8;
        const COUNT: usize = 16;
        const SIZE: usize = 4096;
        let start = Barrier::new(THREADS);
        let requests = MAPPED[0].load(Relaxed);
        let probes = MAPPED[3].load(Relaxed);
        let began = std::time::Instant::now();
        let allocations = std::thread::scope(|scope| {
            (0..THREADS)
                .map(|worker| {
                    let start = &start;
                    scope.spawn(move || {
                        let mut buffers = Vec::new();
                        for _ in 0..COUNT {
                            start.wait();
                            buffers.push(host.uav_buffer(SIZE as u64));
                        }
                        (worker, buffers)
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .collect::<Vec<_>>()
        });
        let millis = began.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(MAPPED[0].load(Relaxed) - requests, (THREADS * COUNT) as u64);
        let barriers = MAPPED[3].load(Relaxed) - probes;
        let total = SIZE * THREADS * COUNT;
        let readback = host
            .read_back_buffer(total as u64)
            .expect("readback buffer");
        let (upload, data) = host.upload_buffer(total as u64).expect("upload buffer");
        let list = host.new_list().expect("readback command list");
        for (worker, buffers) in &allocations {
            for (index, buffer) in buffers.iter().enumerate() {
                let buffer = buffer.as_ref().expect("resident GPU buffer");
                let at = worker * COUNT + index;
                let offset = at * SIZE;
                // SAFETY: independent chunks of our mapped upload buffer and
                // balanced transitions on freshly allocated COMMON buffers.
                unsafe {
                    std::ptr::write_bytes(data.add(offset), at as u8, SIZE);
                    list.list.ResourceBarrier(&[transition(
                        buffer,
                        D3D12_RESOURCE_STATE_COMMON,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    )]);
                    list.list
                        .CopyBufferRegion(buffer, 0, &upload, offset as u64, SIZE as u64);
                    list.list.ResourceBarrier(&[transition(
                        buffer,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                    )]);
                    list.list
                        .CopyBufferRegion(&readback, offset as u64, buffer, 0, SIZE as u64);
                }
            }
        }
        list.close();
        host.execute_sync_internal(&list);
        let mut actual = std::ptr::null_mut();
        // SAFETY: our waited readback list finished filling all these bytes.
        unsafe {
            readback
                .Map(
                    0,
                    Some(&D3D12_RANGE {
                        Begin: 0,
                        End: total,
                    }),
                    Some(&mut actual),
                )
                .unwrap();
            let bytes = std::slice::from_raw_parts(actual.cast::<u8>(), total);
            for (index, chunk) in bytes.chunks_exact(SIZE).enumerate() {
                assert!(
                    chunk.iter().all(|&b| b == index as u8),
                    "GPU buffer {index} mismatched"
                );
            }
            readback.Unmap(0, Some(&D3D12_RANGE::default()));
        }
        assert!((1..=(THREADS * COUNT) as u64).contains(&barriers));
        eprintln!(
            "mapping readback: {} buffers verified, {barriers} barriers, allocation wall time {millis:.2} ms",
            THREADS * COUNT
        );
    }
}
