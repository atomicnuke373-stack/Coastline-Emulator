//! Required-device checks of sparse guest memory -> staging -> GPU texture.
//!
//! These run explicitly, in an isolated process, so a missing D3D12 device
//! is a failure rather than a test that silently passes without a readback.

use std::process::Command;
use std::sync::atomic::Ordering::Relaxed;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_DECOMMIT, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc, VirtualFree,
};

const TEST: &str = "texture::stream_tests::sparse_texture_reuse_readback";
const SIDE: usize = 64;
const PAGE: usize = 4096;
const BYTES: usize = SIDE * SIDE * 4;

#[test]
fn texture_fingerprint_detects_a_write_through_an_aliased_mapping() {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, UnmapViewOfFile,
    };

    const SIZE: usize = 64 << 10;
    struct View(MEMORY_MAPPED_VIEW_ADDRESS);
    impl Drop for View {
        fn drop(&mut self) {
            crate::inplace::views_gone(self.0.Value as usize, SIZE);
            // SAFETY: this is the private test's mapped view, released once.
            unsafe { UnmapViewOfFile(self.0) };
        }
    }

    // SAFETY: a private, zero-initialized section. Both mappings hold
    // their own reference, so the section handle can close after mapping.
    let (first, second) = unsafe {
        let section = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(),
            PAGE_READWRITE, 0, SIZE as u32, std::ptr::null());
        assert!(!section.is_null());
        let first = View(MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, SIZE));
        let second = View(MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, SIZE));
        assert!(!first.0.Value.is_null() && !second.0.Value.is_null());
        assert_ne!(first.0.Value, second.0.Value);
        CloseHandle(section);
        (first, second)
    };
    let first_page = first.0.Value as usize;
    let second_page = second.0.Value as usize;
    let section_key = first_page;
    let at = (first_page + PAGE) as u64;
    crate::inplace::title_memory_view(first_page, SIZE, section_key, 0);
    assert!(!super::fingerprint_has_alias(at, PAGE as u64));
    crate::inplace::title_memory_view(second_page, SIZE, section_key, 0);
    assert!(super::fingerprint_has_alias(at, PAGE as u64));
    assert!(!super::fingerprint_has_alias(at, 0));
    let before = super::fingerprint(at, PAGE as u64);
    // SAFETY: write within the second writable view only. No notice is
    // sent to the texture queue for the first view.
    unsafe { second.0.Value.cast::<u8>().add(PAGE).write(0x5a) };
    assert_ne!(super::fingerprint(at, PAGE as u64), before);
    drop(second);
    assert!(!super::fingerprint_has_alias(at, PAGE as u64));
}

#[test]
#[ignore = "requires D3D12; run explicitly with --features diagnostics and --ignored"]
fn announced_sparse_texture_refresh_is_immediate() {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile, SEC_RESERVE};

    const NAME: &str = "texture::stream_tests::announced_sparse_texture_refresh_is_immediate";
    const CHILD: &str = "COASTLINE_TEST_ANNOUNCED_TEXTURE";
    assert!(cfg!(feature = "diagnostics"), "this fixture requires diagnostics for WARP selection");
    if std::env::var_os(CHILD).is_none() {
        let hardware = std::env::var_os("VICTORY_TEST_TEXTURE_HARDWARE").is_some_and(|v| v == "1");
        let result = Command::new(std::env::current_exe().expect("test executable"))
            .args([NAME, "--ignored", "--exact", "--nocapture", "--test-threads=1"])
            .env(CHILD, "1")
            .env("VICTORY_D3D12_WARP", if hardware { "0" } else { "1" })
            .env("VICTORY_TEXTURE_GUARD", "1")
            .env("VICTORY_TEXTURE_NO_WAIT", "0")
            .env("VICTORY_COMMITTED_QUERY", "1")
            .env("VICTORY_LEVELS_ON_DEMAND", "0")
            .env("VICTORY_THIN", "0")
            .output().expect("launch isolated mapping-notification fixture");
        print!("{}", String::from_utf8_lossy(&result.stdout));
        eprint!("{}", String::from_utf8_lossy(&result.stderr));
        assert!(result.status.success(), "mapping-notification child failed: {}", result.status);
        return;
    }

    let host = crate::host::host().expect("required D3D12 device unavailable; mapping fixture did not run");
    // A reserved section, rather than ordinary private memory, takes the
    // actual view-memory guard/journal path used by streamed textures.
    // This child's placed-resource identities retain the view until exit.
    // SAFETY: a new private pagefile section and a view holding its own
    // reference; only explicitly committed pages below are written.
    let memory = unsafe {
        let section = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(),
            PAGE_READWRITE | SEC_RESERVE, 0, 64 << 10, std::ptr::null());
        assert!(!section.is_null());
        let view = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, 64 << 10);
        CloseHandle(section);
        assert!(!view.Value.is_null());
        view.Value.cast::<u8>()
    };
    let fill_page = |page: usize, byte: u8| {
        let at = memory.wrapping_add(page * PAGE);
        // SAFETY: a page within the private reserved view; the commit makes
        // it writable before filling. Existing guards are opened explicitly.
        assert_eq!(unsafe { VirtualAlloc(at.cast(), PAGE, MEM_COMMIT, PAGE_READWRITE) }.cast::<u8>(), at);
        crate::watch::writing(at as usize, PAGE);
        // SAFETY: this page was just committed, and its guard is open.
        unsafe { std::ptr::write_bytes(at, byte, PAGE) };
    };
    fill_page(0, 0x23);
    let desc = [3, 0, 0, 0, SIDE as u32, 0, SIDE as u32, 0x10001, 28, 1, 0, 1, 0, 0];
    let object = crate::resource::texture_at(memory as u64, &desc).expect("placed texture");
    let copy = crate::resource::host_copy(object).expect("host copy");
    let staging = super::staging(object, &copy, 0).expect("staging");
    let readback = host.read_back_buffer(BYTES as u64).expect("readback");
    let mut expected = vec![0; BYTES];
    expected[..PAGE].fill(0x23);
    staging.refresh();
    let frame = crate::frame::current();
    {
        let last = staging.last.lock().unwrap_or_else(|e| e.into_inner());
        assert_ne!(last.asked, 0, "fixture must use the real guard journal");
        assert_eq!(last.partial, Some(frame));
    }
    check_readback(host, object, &copy.texture, &staging, &readback, &expected);

    // A new page arrives inside the same 30-frame polling interval. Merely
    // consuming its journal stamp without refreshing would lose this update.
    fill_page(1, 0xb7);
    crate::watch::title_memory_remapped(memory.wrapping_add(PAGE) as usize, PAGE);
    expected[PAGE..2 * PAGE].fill(0xb7);
    assert_eq!(crate::frame::current(), frame);
    assert!(!staging.exact.load(Relaxed));
    staging.refresh();
    check_readback(host, object, &copy.texture, &staging, &readback, &expected);

    // A write into an already-present page receives the same immediate
    // treatment; there is still no exact/bake override or new frame.
    crate::watch::writing(memory as usize, PAGE);
    // SAFETY: the first page remains committed and writing opened its guard.
    unsafe { std::ptr::write_bytes(memory, 0x3d, PAGE) };
    expected[..PAGE].fill(0x3d);
    assert_eq!(crate::frame::current(), frame);
    staging.refresh();
    check_readback(host, object, &copy.texture, &staging, &readback, &expected);
    println!("Coastline sparse mapping/write notification fixture passed: 3 GPU readbacks in one frame.");
}

#[test]
#[ignore = "requires D3D12; run explicitly with --features diagnostics and --ignored"]
fn sparse_texture_reuse_readback() {
    assert!(
        cfg!(feature = "diagnostics"),
        "this fixture requires --features diagnostics for WARP selection"
    );
    const CHILD: &str = "VICTORY_TEST_SPARSE_REUSE";
    if std::env::var_os(CHILD).is_none() {
        let hardware = std::env::var_os("VICTORY_TEST_TEXTURE_HARDWARE").is_some_and(|v| v == "1");
        let result = Command::new(std::env::current_exe().expect("test executable"))
            .args([
                TEST,
                "--ignored",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .env("VICTORY_D3D12_WARP", if hardware { "0" } else { "1" })
            .env("VICTORY_TEXTURE_GUARD", "0")
            .env("VICTORY_TEXTURE_NO_WAIT", "0")
            .env("VICTORY_COMMITTED_QUERY", "1")
            .env("VICTORY_LEVELS_ON_DEMAND", "0")
            .env("VICTORY_THIN", "0")
            .output()
            .expect("launch isolated texture fixture");
        print!("{}", String::from_utf8_lossy(&result.stdout));
        eprint!("{}", String::from_utf8_lossy(&result.stderr));
        assert!(
            result.status.success(),
            "sparse stream child failed: {}",
            result.status
        );
        return;
    }

    let host = crate::host::host()
        .expect("required D3D12 device is unavailable; GPU validation did not run");
    // Linear RGBA8 makes the expected pixels independent of the layout
    // implementation: four guest pages are four consecutive groups of rows.
    let desc = [
        3,
        0,
        0,
        0,
        SIDE as u32,
        0,
        SIDE as u32,
        0x10001,
        28,
        1,
        0,
        1,
        0,
        0,
    ];
    let reserved = crate::resource::placed_bytes(&desc).expect("linear texture footprint") as usize;
    assert!(reserved >= BYTES);
    let mut owners = Vec::new();
    for _ in 0..3 {
        // SAFETY: these private reservations live until the child exits.
        // Placed-resource identities retain their addresses for the process.
        let memory =
            unsafe { VirtualAlloc(std::ptr::null(), reserved, MEM_RESERVE, PAGE_NOACCESS) }
                .cast::<u8>();
        assert!(!memory.is_null());
        let object = crate::resource::texture_at(memory as u64, &desc).expect("placed resource");
        let copy = crate::resource::host_copy(object).expect("host texture");
        owners.push((memory, object, copy));
    }
    let readback = host
        .read_back_buffer(BYTES as u64)
        .expect("readback buffer");
    let mut expected = vec![0; BYTES];
    let mut checks = 0;

    for generation in 0..2 {
        for (owner, &(memory, object, ref copy)) in owners.iter().enumerate() {
            let staging = super::staging(object, copy, 0).expect("staging allocation");
            assert_eq!(
                staging.read, BYTES,
                "fixture requires a tightly packed linear guest layout"
            );
            assert_eq!(staging.footprints.len(), 1);
            let rejected_first = vec![0xa7; BYTES];
            {
                let mut last = staging.last.lock().unwrap_or_else(|e| e.into_inner());
                assert!(!last.apply(super::digest(&rejected_first), BYTES, || {
                    staging.detile_with(&rejected_first, |candidate, held| {
                        assert!(staging.detile_parts(&rejected_first, candidate, held));
                        false
                    })
                }));
                assert!(last.content.hash().is_none());
                assert!(!last.content.filled());
                assert!(last.content.retry_pending());
            }
            // Rejecting the first conversion must not expose old pooled
            // allocation contents. There is no accepted image yet: zero.
            check_readback(host, object, &copy.texture, &staging, &readback, &vec![0; BYTES]);
            checks += 1;
            for (step, (readable, inaccessible, clear)) in [
                (15u8, 0u8, false),
                (5, 0, false),
                (0, 0, false), // No data: preserve the preceding image.
                (5, 0, true),  // Readable zero clear: replace that image.
                (15, 0, true), // Full mapping with the same zero contents.
                (6, 0, false), // Only interior pages are readable.
                (0, 2, false), // MEM_COMMIT + NOACCESS is not valid data.
                (15, 0, false),
            ]
            .into_iter()
            .enumerate()
            {
                let seed = generation * 61 + owner * 43 + step * 29;
                let next = set_pages(memory, readable, inaccessible, clear, seed);
                if readable != 0 {
                    expected.copy_from_slice(&next);
                }
                // Keep the same staging identity and digest through every
                // transition; forgetting it here would hide the regression.
                staging.exact.store(true, Relaxed);
                staging.refresh();
                check_readback(host, object, &copy.texture, &staging, &readback, &expected);
                checks += 1;
            }

            // Exercise the real write-watch acceptance path, then return to
            // a prior hashed image. The write-journal selector is not mocked
            // as part of this test; only its refresh operation is invoked.
            let prior = expected.clone();
            let watched = set_pages(memory, 15, 0, false, 191 + owner);
            {
                let mut last = staging.last.lock().unwrap_or_else(|e| e.into_inner());
                assert!(staging.refresh_watched(&mut last, BYTES));
                assert!(last.content.filled());
                assert!(last.content.hash().is_none());
            }
            check_readback(host, object, &copy.texture, &staging, &readback, &watched);
            // SAFETY: set_pages committed all four pages read/write.
            unsafe { std::ptr::copy_nonoverlapping(prior.as_ptr(), memory, BYTES) };
            staging.exact.store(true, Relaxed);
            staging.refresh();
            check_readback(host, object, &copy.texture, &staging, &readback, &prior);
            checks += 2;

            // Inject failure after the real layout converter has already
            // written candidate pixels. The normal transaction must retain
            // every accepted byte and its identity, clear retry suppressors,
            // and leave GPU-visible contents unchanged. Then retry through
            // the ordinary refresh path using the same guest contents.
            let next = set_pages(memory, 15, 0, false, 223 + generation * 13 + owner);
            staging.dirty.store(false, Relaxed); // The readback above uploaded this image.
            let detiled = staging.detiled.load(Relaxed);
            let judged = staging.judged();
            {
                let mut last = staging.last.lock().unwrap_or_else(|e| e.into_inner());
                let accepted_hash = last.content.hash();
                assert!(accepted_hash.is_some());
                last.asked = 17;
                last.partial = Some(29);
                assert!(!last.apply(super::digest(&next), BYTES, || {
                    staging.detile_with(&next, |candidate, held| {
                        assert!(staging.detile_parts(&next, candidate, held));
                        candidate[..PAGE].fill(0xa5);
                        false
                    })
                }));
                assert_eq!(last.content.hash(), accepted_hash);
                assert!(last.content.filled());
                assert!(last.content.retry_pending());
                assert_eq!(last.asked, 0);
                assert_eq!(last.partial, None);
            }
            assert!(!staging.dirty.load(Relaxed));
            assert_eq!(staging.detiled.load(Relaxed), detiled);
            assert_eq!(staging.judged(), judged);
            check_readback(host, object, &copy.texture, &staging, &readback, &prior);
            staging.exact.store(true, Relaxed);
            staging.refresh();
            assert!(!staging.last.lock().unwrap_or_else(|e| e.into_inner()).content.retry_pending());
            check_readback(host, object, &copy.texture, &staging, &readback, &next);
            checks += 2;

            // The next generation allocates fresh staging over the same
            // placed-resource identity, as after eviction.
            super::unstage(object);
        }
    }
    println!(
        "sparse texture validation: {checks} required-device GPU readbacks passed; valid zeros, unreadable pages, watched/hash transitions, transactional conversion failure/retry and staging reuse"
    );
}

fn set_pages(memory: *mut u8, readable: u8, inaccessible: u8, clear: bool, seed: usize) -> Vec<u8> {
    assert_eq!(readable & inaccessible, 0);
    let mut pixels = vec![0; BYTES];
    for page in 0..BYTES / PAGE {
        let at = memory.wrapping_add(page * PAGE);
        // SAFETY: a page in this fixture's private reservation. Decommitting
        // first also resets a preceding NOACCESS page before recommitting it.
        assert_ne!(unsafe { VirtualFree(at.cast(), PAGE, MEM_DECOMMIT) }, 0);
        let bit = 1 << page;
        if readable & bit != 0 {
            // SAFETY: the same reservation; only these committed pages are written.
            assert_eq!(
                unsafe { VirtualAlloc(at.cast(), PAGE, MEM_COMMIT, PAGE_READWRITE) }.cast::<u8>(),
                at
            );
            let bytes = &mut pixels[page * PAGE..(page + 1) * PAGE];
            if !clear {
                for (i, b) in bytes.iter_mut().enumerate() {
                    *b = (seed + page * 17 + i * 3) as u8;
                }
            }
            // SAFETY: the destination was committed read/write immediately above.
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), at, PAGE) };
        } else if inaccessible & bit != 0 {
            // SAFETY: a committed but unreadable page in the same reservation.
            assert_eq!(
                unsafe { VirtualAlloc(at.cast(), PAGE, MEM_COMMIT, PAGE_NOACCESS) }.cast::<u8>(),
                at
            );
        }
    }
    pixels
}

fn check_readback(
    host: &crate::host::Host,
    object: crate::object::This,
    texture: &ID3D12Resource,
    staging: &super::Staging,
    readback: &ID3D12Resource,
    expected: &[u8],
) {
    let list = host.new_list().expect("upload command list");
    let copy = crate::resource::made_copy(object).expect("the fixture's host copy");
    super::record_upload(
        &list,
        object,
        &copy,
        staging,
        &staging.buffer,
        staging.base,
    );
    crate::list::ensure_state(&list, object, D3D12_RESOURCE_STATE_COPY_SOURCE.0 as u32);
    let from = D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: borrowed live resources retained until synchronous completion.
        pResource: unsafe { std::mem::transmute_copy(texture) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: 0,
        },
    };
    let to = D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: as above.
        pResource: unsafe { std::mem::transmute_copy(readback) },
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: 0,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                    Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                    Width: SIDE as u32,
                    Height: SIDE as u32,
                    Depth: 1,
                    RowPitch: (SIDE * 4) as u32,
                },
            },
        },
    };
    // SAFETY: open list, matching RGBA8 texture and aligned readback footprint.
    unsafe { list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
    list.close();
    host.execute_sync_internal(&list);
    let range = D3D12_RANGE {
        Begin: 0,
        End: BYTES,
    };
    let mut data = std::ptr::null_mut();
    // SAFETY: completion above makes all bytes available for CPU readback.
    let actual = unsafe {
        readback
            .Map(0, Some(&range), Some(&mut data))
            .expect("map completed readback");
        let bytes = std::slice::from_raw_parts(data.cast::<u8>(), BYTES).to_vec();
        readback.Unmap(0, Some(&D3D12_RANGE::default()));
        bytes
    };
    assert_eq!(
        actual, expected,
        "GPU texture differs from independently constructed guest pixels"
    );
}
