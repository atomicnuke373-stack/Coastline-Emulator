use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::Converter;

/// Identifies one conversion result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CacheKey(blake3::Hash);

impl CacheKey {
    pub fn new(converter: &dyn Converter, input: &[u8]) -> Self {
        Self::from_parts(converter.id(), converter.version(), &[input])
    }

    /// Hash the concatenation of the parts without allocating the full input.
    pub fn from_parts(id: &str, version: u32, parts: &[&[u8]]) -> Self {
        let mut h = blake3::Hasher::new();
        h.update(id.as_bytes());
        h.update(&[0]);
        h.update(&version.to_le_bytes());
        for part in parts {
            h.update(part);
        }
        CacheKey(h.finalize())
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        self.0.as_bytes()
    }

    pub fn to_hex(&self) -> String {
        self.0.to_hex().to_string()
    }
}

/// Content-addressed store under the user's cache directory.
#[derive(Debug, Clone)]
pub struct Cache {
    root: PathBuf,
}

/// Exclusive ownership of one cache fill until this guard is dropped.
/// The file stays private so callers cannot duplicate or unlock the owner.
#[derive(Debug)]
pub struct FillLock {
    file: File,
}

impl Drop for FillLock {
    fn drop(&mut self) {
        // On Unix, a child briefly inherits descriptors between spawn and
        // exec even when they are close-on-exec. Closing only our descriptor
        // would leave the flock owned by that inherited description. Release
        // ownership explicitly before the File closes.
        loop {
            match self.file.unlock() {
                Ok(()) => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => {
                    tracing::warn!(%error, "releasing cache fill lock failed");
                    break;
                }
            }
        }
    }
}

impl Cache {
    /// Opens (creating) a cache at `root`. Refuses locations inside the repo.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        victory_core::ensure_outside_repo(&root)?;
        std::fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
        Ok(Cache { root })
    }

    pub fn path_for(&self, key: &CacheKey) -> PathBuf {
        let hex = key.to_hex();
        self.root.join(&hex[..2]).join(&hex[2..])
    }

    /// Coordinates a cold fill of one key across threads and processes. Keep
    /// the returned guard alive until publication, and recheck the entry after
    /// acquiring it: another compiler may have completed while we waited.
    ///
    /// Dropping the guard explicitly releases ownership before closing its
    /// handle; the operating system also releases it when all owner handles
    /// close after process termination. Lock files deliberately remain on disk:
    /// deleting one could let a new process lock a different inode while an
    /// older handle still owns the original. File existence is never ownership.
    pub fn lock_fill(&self, key: &CacheKey, timeout: Duration) -> io::Result<FillLock> {
        let hex = key.to_hex();
        let dir = self.root.join(".locks").join(&hex[..2]);
        std::fs::create_dir_all(&dir)?;
        let file = File::options().read(true).write(true).create(true).truncate(false)
            .open(dir.join(&hex[2..]))?;
        let began = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(FillLock { file }),
                Err(std::fs::TryLockError::WouldBlock) => {}
                Err(std::fs::TryLockError::Error(error)) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(std::fs::TryLockError::Error(error)) => return Err(error),
            }
            let remaining = timeout.saturating_sub(began.elapsed());
            if remaining.is_zero() {
                return Err(io::Error::new(io::ErrorKind::TimedOut,
                    format!("timed out waiting for cache fill {}", key.to_hex())));
            }
            std::thread::sleep(remaining.min(Duration::from_millis(20)));
        }
    }

    /// Returns the cached output for `input`, converting it first if needed.
    pub fn get_or_convert(&self, converter: &dyn Converter, input: &[u8]) -> Result<PathBuf> {
        let key = CacheKey::new(converter, input);
        let path = self.path_for(&key);
        if path.is_file() {
            tracing::trace!(converter = converter.id(), key = %key.to_hex(), "cache hit");
            return Ok(path);
        }
        let output = converter
            .convert(input)
            .with_context(|| format!("converter {} v{}", converter.id(), converter.version()))?;
        self.publish(&key, &output)?;
        Ok(path)
    }

    /// Atomically replace an entry, including a damaged existing entry.
    pub fn publish(&self, key: &CacheKey, output: &[u8]) -> io::Result<()> {
        let path = self.path_for(key);
        let dir = path.parent().expect("hashed path has a parent");
        std::fs::create_dir_all(dir)?;
        // Write-then-rename so readers never see partial output.
        let (tmp, mut file) = tempfile_in(dir)?;
        let written = file.write_all(output);
        drop(file);
        let published = written.and_then(|()| std::fs::rename(&tmp, &path));
        if published.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        published
    }
}

fn tempfile_in(dir: &Path) -> io::Result<(PathBuf, File)> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    create_tempfile_in(dir, &COUNTER)
}

fn create_tempfile_in(dir: &Path, counter: &AtomicU64) -> io::Result<(PathBuf, File)> {
    // An interrupted writer can leave a file behind, and process IDs are
    // reused. Keep it intact and try a new name rather than failing a miss.
    for _ in 0..128 {
        let n = counter.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!(".tmp-{}-{n}", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create a unique cache staging file after 128 attempts",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn fill_lock_times_out_without_stealing_live_ownership() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let key = CacheKey::from_parts("test.fill-lock", 1, &[b"same"]);
        let owner = cache.lock_fill(&key, Duration::from_secs(1)).unwrap();
        let began = Instant::now();
        let error = cache.lock_fill(&key, Duration::from_millis(40)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(began.elapsed() >= Duration::from_millis(40));
        assert!(matches!(cache.lock_fill(&key, Duration::ZERO), Err(e) if e.kind() == io::ErrorKind::TimedOut));
        drop(owner);
        assert!(cache.lock_fill(&key, Duration::from_secs(1)).is_ok());
    }

    #[test]
    fn fill_locks_are_per_key_and_reusable_after_close() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let first = CacheKey::from_parts("test.fill-lock", 1, &[b"first"]);
        let second = CacheKey::from_parts("test.fill-lock", 1, &[b"second"]);
        let a = cache.lock_fill(&first, Duration::ZERO).unwrap();
        let b = cache.lock_fill(&second, Duration::ZERO).unwrap();
        drop(a);
        // The lock file remains, but ownership does not: no stale-file/PID cleanup.
        let a = cache.lock_fill(&first, Duration::ZERO).unwrap();
        drop((a, b));
    }

    /// A duplicate shares Unix's open file description, just like a child
    /// inheriting it during spawn. It must not prolong a completed fill or
    /// release the next owner's lock when that stale descriptor closes.
    #[cfg(unix)]
    #[test]
    fn dropping_fill_lock_releases_inherited_ownership_without_unlocking_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let key = CacheKey::from_parts("test.fill-lock", 1, &[b"inherited"]);
        let owner = cache.lock_fill(&key, Duration::ZERO).unwrap();
        let inherited = owner.file.try_clone().unwrap();
        assert!(matches!(cache.lock_fill(&key, Duration::ZERO), Err(e) if e.kind() == io::ErrorKind::TimedOut));

        drop(owner);
        let replacement = cache.lock_fill(&key, Duration::ZERO).unwrap();
        drop(inherited);
        assert!(matches!(cache.lock_fill(&key, Duration::ZERO), Err(e) if e.kind() == io::ErrorKind::TimedOut));

        drop(replacement);
        assert!(cache.lock_fill(&key, Duration::ZERO).is_ok());
    }

    struct Upper {
        version: u32,
        runs: AtomicUsize,
    }

    impl Converter for Upper {
        fn id(&self) -> &'static str {
            "test.upper"
        }
        fn version(&self) -> u32 {
            self.version
        }
        fn convert(&self, input: &[u8]) -> Result<Vec<u8>> {
            self.runs.fetch_add(1, Ordering::Relaxed);
            Ok(input.to_ascii_uppercase())
        }
    }

    #[test]
    fn converts_once_then_hits() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = Cache::open(tmp.path().join("cache")).unwrap();
        let conv = Upper {
            version: 1,
            runs: AtomicUsize::new(0),
        };
        let a = cache.get_or_convert(&conv, b"abc").unwrap();
        let b = cache.get_or_convert(&conv, b"abc").unwrap();
        assert_eq!(a, b);
        assert_eq!(std::fs::read(&a).unwrap(), b"ABC");
        assert_eq!(conv.runs.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn failed_publication_removes_the_staging_file() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = Cache::open(tmp.path().join("cache")).unwrap();
        let conv = Upper {
            version: 1,
            runs: AtomicUsize::new(0),
        };
        let path = cache.path_for(&CacheKey::new(&conv, b"abc"));
        std::fs::create_dir_all(&path).unwrap();

        assert!(cache.get_or_convert(&conv, b"abc").is_err());
        assert!(path.is_dir());
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
    }

    #[test]
    fn staging_retries_collisions_without_changing_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let counter = AtomicU64::new(0);
        for n in 0..2 {
            std::fs::write(
                dir.path().join(format!(".tmp-{}-{n}", std::process::id())),
                b"stale",
            )
            .unwrap();
        }

        let (path, mut file) = create_tempfile_in(dir.path(), &counter).unwrap();
        file.write_all(b"fresh").unwrap();
        drop(file);
        assert_eq!(
            path.file_name().unwrap(),
            format!(".tmp-{}-2", std::process::id()).as_str()
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"fresh");
        for n in 0..2 {
            assert_eq!(
                std::fs::read(dir.path().join(format!(".tmp-{}-{n}", std::process::id()))).unwrap(),
                b"stale"
            );
        }
        assert_eq!(counter.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn staging_collision_retries_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let counter = AtomicU64::new(0);
        for n in 0..128 {
            std::fs::write(
                dir.path().join(format!(".tmp-{}-{n}", std::process::id())),
                b"stale",
            )
            .unwrap();
        }

        let error = create_tempfile_in(dir.path(), &counter).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(counter.load(Ordering::Relaxed), 128);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 128);
    }

    #[test]
    fn staging_does_not_retry_other_io_errors() {
        let dir = tempfile::tempdir().unwrap();
        let counter = AtomicU64::new(0);
        let missing = dir.path().join("missing");

        let error = create_tempfile_in(&missing, &counter).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(counter.load(Ordering::Relaxed), 1);
        assert!(!missing.exists());
    }

    #[test]
    fn concurrent_processes_only_publish_whole_entries() {
        const SIZE: usize = 128 * 1024;
        const WORKER: &str = "VICTORY_TEST_CACHE_WRITER";
        let key = CacheKey::from_parts("test.race", 1, &[b"input"]);
        if let Ok(worker) = std::env::var(WORKER) {
            let cache = Cache::open(PathBuf::from(std::env::var_os("VICTORY_TEST_CACHE_DIR").unwrap())).unwrap();
            let payload = vec![worker.parse::<u8>().unwrap(); SIZE];
            for _ in 0..32 {
                cache.publish(&key, &payload).unwrap();
            }
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let path = cache.path_for(&key);
        cache.publish(&key, &vec![0; SIZE]).unwrap();
        let mut children: Vec<_> = (1..=6).map(|i| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "cache::tests::concurrent_processes_only_publish_whole_entries"])
                .env(WORKER, i.to_string()).env("VICTORY_TEST_CACHE_DIR", dir.path())
                .stdout(std::process::Stdio::null()).spawn().unwrap()
        }).collect();
        let mut reads = 0;
        loop {
            let bytes = std::fs::read(&path).unwrap();
            assert_eq!(bytes.len(), SIZE);
            assert!(bytes.iter().all(|&v| v == bytes[0]));
            reads += 1;
            if children.iter_mut().all(|c| c.try_wait().unwrap().is_some()) {
                break;
            }
        }
        for mut child in children {
            assert!(child.wait().unwrap().success());
        }
        assert_ne!(std::fs::read(&path).unwrap()[0], 0, "at least one writer replaced the seed");
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        println!("6 processes x 32 atomic replacements, {reads} complete concurrent reads");
    }

    #[test]
    fn version_bump_invalidates() {
        let v1 = Upper {
            version: 1,
            runs: AtomicUsize::new(0),
        };
        let v2 = Upper {
            version: 2,
            runs: AtomicUsize::new(0),
        };
        assert_ne!(CacheKey::new(&v1, b"x"), CacheKey::new(&v2, b"x"));
    }

    #[test]
    fn refuses_cache_inside_repo() {
        let inside = Path::new(env!("CARGO_MANIFEST_DIR")).join("cache");
        assert!(Cache::open(inside).is_err());
    }
}
