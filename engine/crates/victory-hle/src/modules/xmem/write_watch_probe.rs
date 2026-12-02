//! A host-only check that can run under the same Wine prefix as the engine.

use std::ffi::c_void;
use std::io::{Error, Result};
use std::ptr::{NonNull, null, null_mut};
use std::time::Instant;

use windows_sys::Win32::System::Memory::{
    GetWriteWatch, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
};

const REGION_BYTES: usize = 64 << 20;
const RESET: u32 = 1;

struct Region(NonNull<c_void>);

impl Drop for Region {
    fn drop(&mut self) {
        // SAFETY: this is the reservation's base and MEM_RELEASE requires size zero.
        unsafe { VirtualFree(self.0.as_ptr(), 0, MEM_RELEASE) };
    }
}

impl Region {
    fn dirty_pages(&self, pages: &mut [*mut c_void]) -> Result<(usize, usize)> {
        let mut count = pages.len();
        let mut page_bytes = 0;
        // SAFETY: the region is live and each output has the declared size.
        let code = unsafe {
            GetWriteWatch(RESET, self.0.as_ptr(), REGION_BYTES, pages.as_mut_ptr(), &mut count, &mut page_bytes)
        };
        if code != 0 {
            return Err(Error::from_raw_os_error(code as i32));
        }
        if count > pages.len() {
            return Err(Error::other("GetWriteWatch returned too many addresses"));
        }
        Ok((count, page_bytes as usize))
    }
}

/// Checks dirty pages and reset behaviour and prints timings for comparison.
pub fn run() -> Result<()> {
    // SAFETY: ask the OS for a new private read/write reservation at any address.
    let region = unsafe {
        VirtualAlloc(null(), REGION_BYTES, MEM_RESERVE | MEM_COMMIT | super::MEM_WRITE_WATCH, PAGE_READWRITE)
    };
    let region = Region(NonNull::new(region).ok_or_else(std::io::Error::last_os_error)?);
    let (count, page_bytes) = region.dirty_pages(&mut [null_mut()])?;
    if count != 0 {
        return Err(Error::other("the new write-watch region already contains dirty pages"));
    }
    if page_bytes == 0 || !REGION_BYTES.is_multiple_of(page_bytes) {
        return Err(Error::other(format!("invalid write-watch page size {page_bytes}")));
    }

    let base = region.0.as_ptr().cast::<u8>();
    let mut pages = vec![null_mut(); REGION_BYTES / page_bytes];
    // Commit the pages before measuring tracking overhead.
    for offset in (0..REGION_BYTES).step_by(page_bytes) {
        // SAFETY: every offset lies within this process's private region.
        unsafe { base.add(offset).write_volatile(1) };
    }
    if region.dirty_pages(&mut pages)?.0 != pages.len() {
        return Err(Error::other("write watch missed pages in the initial full pass"));
    }

    let stride = 4 * page_bytes;
    let expected = REGION_BYTES.div_ceil(stride);
    println!("Write watch on 64 MiB, {page_bytes}-byte pages, {expected} writes per pass");
    for pass in 1..=3 {
        let started = Instant::now();
        for offset in (0..REGION_BYTES).step_by(stride) {
            // SAFETY: this write is within the same private region.
            unsafe { base.add(offset).write_volatile(pass) };
        }
        let writes = started.elapsed();
        let querying = Instant::now();
        let (count, granularity) = region.dirty_pages(&mut pages)?;
        let query = querying.elapsed();
        if granularity != page_bytes || count != expected {
            return Err(Error::other(format!("expected {expected} dirty pages, received {count} at granularity {granularity}")));
        }
        pages[..count].sort_unstable_by_key(|p| p.addr());
        if !pages[..count].iter().zip((0..REGION_BYTES).step_by(stride))
            .all(|(page, offset)| page.addr() == base.addr() + offset)
        {
            return Err(Error::other("write watch returned unexpected page addresses"));
        }
        if region.dirty_pages(&mut pages)?.0 != 0 {
            return Err(Error::other("write watch did not clear after reset"));
        }
        println!("Pass {pass}   writes {:.2} ms   query and reset {:.2} ms", writes.as_secs_f64() * 1000.0, query.as_secs_f64() * 1000.0);
    }
    println!("Write watch passed");
    Ok(())
}
