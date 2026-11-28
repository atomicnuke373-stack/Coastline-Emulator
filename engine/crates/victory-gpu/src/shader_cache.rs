//! Translated shaders kept on disk (decision 0003): under the configured
//! cache folder, keyed by the container's content and by the translator
//! that translated it (its source fingerprint and settings, see `build`), so
//! a changed translator never serves an old translation. Entries go through
//! `victory-pipeline`'s content-addressed cache, which writes them
//! atomically; an entry that does not read back is translated again.
//!
//! The entry is our own encoding of [`HostShader`]: a field added to it
//! must be added to `encode` and `decode` too (entries of older builds
//! are ignored anyway).

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicU64, Ordering};

use victory_pipeline::{Cache, CacheKey};
use victory_shader::emit::{HostShader, StaticSampler, UserData};
use victory_shader::resource::RootIndexedView;
use victory_shader::{HwStage, RootType};

static CACHE: OnceLock<Cache> = OnceLock::new();
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);

/// Keeps translated shaders in `dir` from now on.
pub fn use_shader_cache(dir: PathBuf) {
    #[cfg(windows)]
    crate::pipeline::samplers::use_folder(dir.with_file_name("pipelines"));
    match Cache::open(dir) {
        Ok(cache) => {
            let _ = CACHE.set(cache);
        }
        Err(e) => tracing::warn!(error = %e, "no shader cache"),
    }
}

/// Shaders found in the cache and translated since the start.
pub(crate) fn counts() -> (u64, u64) {
    (HITS.load(Ordering::Relaxed), MISSES.load(Ordering::Relaxed))
}

/// What identifies the translation, besides the container: the shader
/// crate's fingerprint (its source, every switch it reads, the host facts the
/// device gave it, the loop limit, barrier waits and clean-up passes) and
/// the cache schema (versioned in `entry_key`). Not the whole executable any more: a
/// rebuild that leaves the translator alone keeps its translations (each new
/// build used to translate the title's thousands of shaders again, which kept
/// the first minutes of every test run short of pipelines).
/// `VICTORY_SHADER_CACHE_KEY=exe` restores the old key (the executable's hash).
/// Worked out per lookup, so a translation made before the device said its
/// wave size is never filed under the later key.
fn build() -> [u8; 32] {
    static WARNED: std::sync::Once = std::sync::Once::new();
    let limit = victory_shader::emit::loop_limit();
    if limit != victory_shader::emit::DEFAULT_LOOP_LIMIT {
        WARNED.call_once(|| tracing::warn!(limit, "VICTORY_SHADER_LOOP_LIMIT: translated loops stop sooner"));
    }
    static EXE: OnceLock<Option<[u8; 32]>> = OnceLock::new();
    let exe = EXE.get_or_init(|| {
        if std::env::var_os("VICTORY_SHADER_CACHE_KEY").is_some_and(|v| v == "exe") {
            match std::env::current_exe().and_then(std::fs::read) {
                Ok(bytes) => Some(*blake3::hash(&bytes).as_bytes()),
                Err(e) => {
                    tracing::warn!(error = %e, "cannot read our executable; keying on the translator");
                    None
                }
            }
        } else {
            None
        }
    });
    // Offline shader warming may provide both adapter facts explicitly.
    #[cfg(windows)]
    if victory_shader::emit::view_heap_limit() == 0 {
        crate::descriptor::host::probe_view_limit();
    } else if victory_shader::emit::host_settings()[0] == 0 {
        let _ = crate::host::host();
    }
    thread_local! {
        static LAST_BUILD: std::cell::RefCell<LastBuild> = const { std::cell::RefCell::new(None) };
    }
    let fingerprint = victory_shader::emit::translation_fingerprint();
    LAST_BUILD.with_borrow_mut(|last| cached_build(last, fingerprint, |fingerprint| {
        let mut h = blake3::Hasher::new();
        h.update(b"victory shader cache key 3\0");
        if let Some(exe) = exe {
            h.update(exe);
        }
        h.update(fingerprint);
        *h.finalize().as_bytes()
    }))
}

type LastBuild = Option<(Vec<u8>, [u8; 32])>;

// A worker may see the GPU's wave size or view limit change after device creation.
// Recheck the full fingerprint on a hit and recompute its digest only on a miss.
fn cached_build(last: &mut LastBuild, fingerprint: Vec<u8>, make: impl FnOnce(&[u8]) -> [u8; 32]) -> [u8; 32] {
    if let Some((known, value)) = last.as_ref() && known == &fingerprint {
        return *value;
    }
    let value = make(&fingerprint);
    *last = Some((fingerprint, value));
    value
}

/// The pipeline cache shares the same complete translator fingerprint.
pub(crate) fn translation() -> [u8; 32] {
    build()
}

/// NVIDIA's `victory shaders` command returns true for an existing entry.
pub fn precompile(container: &[u8]) -> Result<bool, String> {
    let _ = crate::host::host();
    warm(container).map(|fresh| !fresh)
}

/// The offline warm-up (`victory translate --warm`): `container` is
/// translated into the cache unless it is there already. `Ok(true)`: it
/// was translated now. Needs [`use_shader_cache`] and the same host facts
/// the run will have (`victory_shader::emit::translation_fingerprint`).
pub fn warm(container: &[u8]) -> Result<bool, String> {
    load(container, Persistence::Required).map(|(_, fresh)| fresh)
}

/// The game can use a successful translation even if cache storage fails.
/// Explicit precompilation must report a failure if it cannot store it.
#[derive(Clone, Copy)]
pub(crate) enum Persistence {
    BestEffort,
    Required,
}

pub(crate) fn host_shader(container: &[u8]) -> Result<HostShader, String> {
    load(container, Persistence::BestEffort).map(|(shader, _)| shader)
}

pub(crate) fn load(container: &[u8], persistence: Persistence) -> Result<(HostShader, bool), String> {
    let translate = |c: &[u8]| victory_shader::emit::translate(c).map_err(|e| e.to_string());
    let (shader, fresh) = match (CACHE.get(), persistence) {
        (Some(cache), _) => cached(cache, &build(), container, persistence, translate),
        (None, Persistence::BestEffort) => translate(container).map(|shader| (shader, true)),
        (None, Persistence::Required) => Err("no shader cache".to_owned()),
    }?;
    // Preserve upstream's sampler book on cache hits and new translations.
    #[cfg(windows)]
    crate::pipeline::samplers::know(&shader.static_samplers);
    Ok((shader, fresh))
}

fn entry_key(build: &[u8; 32], container: &[u8]) -> CacheKey {
    CacheKey::from_parts("shader.dxil", 2, &[build, container])
}

fn cached(
    cache: &Cache,
    build: &[u8; 32],
    container: &[u8],
    persistence: Persistence,
    translate: impl FnOnce(&[u8]) -> Result<HostShader, String>,
) -> Result<(HostShader, bool), String> {
    let key = entry_key(build, container);
    let path = cache.path_for(&key);
    let read = || {
        let bytes = std::fs::read(&path).ok()?;
        let shader = decode(&key, &bytes)?;
        HITS.fetch_add(1, Ordering::Relaxed);
        Some((shader, false))
    };
    if let Some(hit) = read() {
        return Ok(hit);
    }
    // Only cold fills take a lock. Recheck after waiting for the worker that
    // may have completed this key. Other processes publish by atomic rename.
    static FILLS: [Mutex<()>; 256] = [const { Mutex::new(()) }; 256];
    let _fill = FILLS[usize::from(key.as_bytes()[0])].lock().unwrap_or_else(|e| e.into_inner());
    if let Some(hit) = read() {
        return Ok(hit);
    }
    let shader = translate(container)?;
    MISSES.fetch_add(1, Ordering::Relaxed);
    if let Err(error) = cache.publish(&key, &encode(&key, &shader)) {
        if matches!(persistence, Persistence::Required) {
            return Err(format!("writing shader cache entry {}: {error}", path.display()));
        }
        tracing::debug!(path = %path.display(), %error, "using translated shader without disk cache");
    }
    Ok((shader, true))
}

const MAGIC: &[u8; 4] = b"VSH2";
const STAGES: [HwStage; 8] = [
    HwStage::Ls,
    HwStage::Hs,
    HwStage::Es,
    HwStage::Gs,
    HwStage::Vs,
    HwStage::Ps,
    HwStage::Ms,
    HwStage::Cs,
];

fn root_code(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

fn root_type(code: u32) -> RootType {
    match code {
        0 => RootType::Constants,
        1 => RootType::Descriptor,
        2 => RootType::Table,
        3 => RootType::ImmediateSampler,
        4 => RootType::ResourceHeap,
        5 => RootType::SamplerHeap,
        x => RootType::Other(x - 6),
    }
}

/// Little-endian words and length-prefixed lists.
fn encode(key: &CacheKey, s: &HostShader) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u32;
    word(&mut out, stage);
    word(&mut out, s.dxil.len() as u32);
    out.extend(&s.dxil);
    word(&mut out, s.user_data.len() as u32);
    for u in &s.user_data {
        for v in [u.index, u32::from(u.slot), root_code(u.root), u.dword] {
            word(&mut out, v);
        }
    }
    word(&mut out, s.samplers.len() as u32);
    for sampler in &s.samplers {
        for &v in sampler {
            word(&mut out, v);
        }
    }
    word(&mut out, s.static_samplers.len() as u32);
    for t in &s.static_samplers {
        let [u, v, w] = t.address;
        let words = [
            t.filter,
            u,
            v,
            w,
            t.mip_lod_bias.to_bits(),
            t.max_anisotropy,
            t.comparison,
            t.border,
            t.min_lod.to_bits(),
            t.max_lod.to_bits(),
        ];
        for v in words {
            word(&mut out, v);
        }
    }
    for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend(slots);
    }
    word(&mut out, s.root_indexed_views.len() as u32);
    for view in &s.root_indexed_views {
        for value in [
            u32::from(view.table_slot),
            u32::from(view.constant_slot),
            view.constant_dword,
            view.byte_offset,
            u32::from(view.shift),
        ] {
            word(&mut out, value);
        }
    }
    let checksum = blake3::keyed_hash(key.as_bytes(), &out);
    out.extend_from_slice(checksum.as_bytes());
    out
}

fn decode(key: &CacheKey, bytes: &[u8]) -> Option<HostShader> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn list(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
    }
    let (payload, checksum) = bytes.split_at_checked(bytes.len().checked_sub(32)?)?;
    if !payload.starts_with(MAGIC) || blake3::keyed_hash(key.as_bytes(), payload).as_bytes() != checksum {
        return None;
    }
    let mut r = Reader(&payload[MAGIC.len()..]);
    let stage = *STAGES.get(r.word()? as usize)?;
    let dxil = r.list()?;
    let n = r.word()? as usize;
    let mut user_data = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        user_data.push(UserData {
            index: r.word()?,
            slot: u8::try_from(r.word()?).ok()?,
            root: root_type(r.word()?),
            dword: r.word()?,
        });
    }
    let n = r.word()? as usize;
    let mut samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
    }
    let n = r.word()? as usize;
    let mut static_samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        static_samplers.push(StaticSampler {
            filter: r.word()?,
            address: [r.word()?, r.word()?, r.word()?],
            mip_lod_bias: f32::from_bits(r.word()?),
            max_anisotropy: r.word()?,
            comparison: r.word()?,
            border: r.word()?,
            min_lod: f32::from_bits(r.word()?),
            max_lod: f32::from_bits(r.word()?),
        });
    }
    let root_cbvs = r.list()?;
    let root_srvs = r.list()?;
    let root_uavs = r.list()?;
    let n = r.word()? as usize;
    let mut root_indexed_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        root_indexed_views.push(RootIndexedView {
            table_slot: u8::try_from(r.word()?).ok()?,
            constant_slot: u8::try_from(r.word()?).ok()?,
            constant_dword: r.word()?,
            byte_offset: r.word()?,
            shift: u8::try_from(r.word()?).ok().filter(|&s| s < 32)?,
        });
    }
    r.0.is_empty().then_some(HostShader {
        stage,
        dxil,
        user_data,
        samplers,
        static_samplers,
        root_cbvs,
        root_srvs,
        root_uavs,
        root_indexed_views,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_cache_rechecks_device_and_shader_options() {
        let mut last = None;
        let mut calls = 0;
        for key in [b"32/low", b"32/low", b"64/low", b"64/max", b"32/low"] {
            let actual = cached_build(&mut last, key.to_vec(), |bytes| {
                calls += 1;
                *blake3::hash(bytes).as_bytes()
            });
            assert_eq!(actual, *blake3::hash(key).as_bytes());
        }
        assert_eq!(calls, 4);
    }

    fn shader() -> HostShader {
        HostShader {
            stage: HwStage::Ps,
            dxil: b"DXBC and the rest".to_vec(),
            user_data: vec![UserData {
                index: 8,
                slot: 1,
                root: RootType::Table,
                dword: 0,
            }],
            samplers: vec![[0x400, 0xc0_0000, 0x18f0_0000, 0]],
            static_samplers: vec![StaticSampler::from_words([
                0x400,
                0xc0_0000,
                0x18f0_0000,
                0,
            ])],
            root_cbvs: vec![2],
            root_srvs: vec![0, 3],
            root_uavs: vec![1],
            root_indexed_views: vec![RootIndexedView {
                table_slot: 1,
                constant_slot: 2,
                constant_dword: 3,
                byte_offset: 32,
                shift: 5,
            }],
        }
    }

    #[test]
    fn translations_come_back_from_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let build = [7u8; 32];
        let container = b"a console container".as_slice();
        let runs = AtomicU64::new(0);
        let translate = |_: &[u8]| {
            runs.fetch_add(1, Ordering::Relaxed);
            Ok(shader())
        };
        assert_eq!(cached(&cache, &build, container, Persistence::Required, translate), Ok((shader(), true)));
        assert_eq!(cached(&cache, &build, container, Persistence::Required, translate), Ok((shader(), false)));
        assert_eq!(runs.load(Ordering::Relaxed), 1, "the second came from disk");

        // Another build translates again.
        assert_eq!(cached(&cache, &[8; 32], container, Persistence::Required, translate), Ok((shader(), true)));
        assert_eq!(runs.load(Ordering::Relaxed), 2);

        // A damaged entry is a miss, translated and stored again.
        for e in walk(dir.path()) {
            std::fs::write(e, b"VSH1 broken").unwrap();
        }
        assert_eq!(cached(&cache, &build, container, Persistence::Required, translate), Ok((shader(), true)));
        assert_eq!(runs.load(Ordering::Relaxed), 3);
        assert_eq!(cached(&cache, &build, container, Persistence::Required, translate), Ok((shader(), false)));
        assert_eq!(runs.load(Ordering::Relaxed), 3);

        // Failures are not stored.
        let fail = |_: &[u8]| Err::<HostShader, _>("unsupported".to_owned());
        assert!(cached(&cache, &build, b"other", Persistence::Required, fail).is_err());
    }

    fn walk(dir: &std::path::Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().is_dir() {
                files.extend(walk(&e.path()));
            } else {
                files.push(e.path());
            }
        }
        files
    }

    #[test]
    fn concurrent_fills_translate_the_same_shader_once() {
        use std::sync::Barrier;
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let container = b"synthetic cache concurrency fixture";
        let expected = shader();
        let barrier = Barrier::new(12);
        let translations = AtomicU64::new(0);
        std::thread::scope(|scope| {
            let mut workers = Vec::new();
            for _ in 0..12 {
                workers.push(scope.spawn(|| {
                    barrier.wait();
                    let (shader, fresh) = cached(&cache, &[3; 32], container, Persistence::Required, |_| {
                        translations.fetch_add(1, Ordering::Relaxed);
                        std::thread::sleep(Duration::from_millis(25));
                        Ok(shader())
                    }).unwrap();
                    assert_eq!(shader, expected);
                    fresh
                }));
            }
            assert_eq!(workers.into_iter().map(|w| w.join().unwrap()).filter(|&fresh| fresh).count(), 1);
        });
        assert_eq!(translations.load(Ordering::Relaxed), 1);
        println!("Concurrent requests=12 actual translations=1, all shader results match");
    }

    #[test]
    fn failures_preserve_gameplay_and_offline_warming_can_retry() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let key = entry_key(&[3; 32], b"shader");
        let path = cache.path_for(&key);
        // A directory at the final pathname prevents replacement, even as root.
        std::fs::create_dir_all(&path).unwrap();
        let load = |persistence| cached(&cache, &[3; 32], b"shader", persistence, |_| Ok(shader()));
        assert_eq!(load(Persistence::BestEffort), Ok((shader(), true)));
        assert!(load(Persistence::Required).unwrap_err().contains("writing shader cache entry"));
        std::fs::remove_dir(path).unwrap();
        assert_eq!(load(Persistence::Required), Ok((shader(), true)));
        assert_eq!(load(Persistence::Required), Ok((shader(), false)));
    }

    #[test]
    fn reject_entry_copied_from_another_shader_and_repair_once() {
        let dir = tempfile::tempdir().unwrap();
        let cache = Cache::open(dir.path()).unwrap();
        let key = entry_key(&[4; 32], b"other");
        cache.publish(&key, &encode(&entry_key(&[4; 32], b"source"), &shader())).unwrap();
        let result = cached(&cache, &[4; 32], b"other", Persistence::Required, |_| Ok(shader()));
        assert_eq!(result, Ok((shader(), true)));
        assert_eq!(decode(&key, &std::fs::read(cache.path_for(&key)).unwrap()), Some(shader()));
        let result = cached(&cache, &[4; 32], b"other", Persistence::Required, |_| panic!("recompiled repaired entry"));
        assert_eq!(result, Ok((shader(), false)));
    }

    #[test]
    fn offline_warm_and_gameplay_share_entries_across_processes() {
        const CHILD_MODE: &str = "VICTORY_TEST_CACHE_REOPEN";
        let fixture = b"synthetic cache process fixture";
        if let Some(mode) = std::env::var_os(CHILD_MODE) {
            let dir = std::env::var_os("VICTORY_TEST_CACHE_DIR").unwrap();
            let cache = Cache::open(PathBuf::from(dir)).unwrap();
            let (warmed, fresh) = cached(&cache, &[7; 32], fixture, Persistence::Required, |_| Ok(shader())).unwrap();
            assert_eq!(fresh, mode == "cold");
            let (gameplay, fresh) = cached(&cache, &[7; 32], fixture, Persistence::BestEffort,
                |_| panic!("gameplay must reuse the warmed entry")).unwrap();
            assert!(!fresh);
            assert_eq!(gameplay, warmed);
            let (hits, misses) = counts();
            assert_eq!((hits, misses), if mode == "cold" { (1, 1) } else { (2, 0) });
            println!("Process {mode:?} warm + game: hits={hits} translations={misses}");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let test_name = "shader_cache::tests::offline_warm_and_gameplay_share_entries_across_processes";
        for mode in ["cold", "warm"] {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test_name, "--nocapture"])
                .env(CHILD_MODE, mode).env("VICTORY_TEST_CACHE_DIR", dir.path())
                .output().unwrap();
            assert!(child.status.success(), "{}", String::from_utf8_lossy(&child.stderr));
            let output = String::from_utf8_lossy(&child.stdout);
            let proof = output.lines().find(|line| line.starts_with("Process ")).expect("child ran");
            println!("{proof}");
        }
    }

    #[test]
    fn entries_round_trip_and_reject_damage() {
        let key = entry_key(&[7; 32], b"shader");
        let bytes = encode(&key, &shader());
        assert_eq!(decode(&key, &bytes), Some(shader()));
        for index in 0..bytes.len() {
            let mut damaged = bytes.clone();
            damaged[index] ^= 1;
            assert_eq!(decode(&key, &damaged), None, "byte {index}");
        }
        assert_eq!(decode(&entry_key(&[7; 32], b"other"), &bytes), None);
        assert_eq!(decode(&key, &bytes[..bytes.len() - 1]), None);
        assert_eq!(decode(&key, &[bytes.as_slice(), &[0]].concat()), None);
        assert_eq!(decode(&key, b"VSH1"), None);
    }
}
