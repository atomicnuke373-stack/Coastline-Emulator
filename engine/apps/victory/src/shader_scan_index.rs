//! File ranges found by a complete shader scan. No shader bytes are saved
//! here. Re-reading just the ranges lets the real translation cache decide
//! what is still usable under the current translator and GPU settings.

use std::fs::{File, Metadata};
use std::io::{self, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

// Change the version when the set of recognized source records changes.
const INDEX_VERSION: &str = "coastline shader source ranges v1";
const MAX_INDEX_BYTES: usize = 8 << 20;
const MAX_GAP: u64 = 16 << 10;
pub(crate) const MAX_SPANS: usize = (MAX_INDEX_BYTES - 65) / 16;

pub(crate) struct FileIndex {
    path: PathBuf,
    stamp: blake3::Hash,
    size: u64,
}

pub(crate) struct Ranges {
    pub packed: bool,
    pub spans: Vec<Range<u64>>,
}

impl FileIndex {
    pub fn new(folder: &Path, path: &Path, file: &File, metadata: &Metadata) -> Option<Self> {
        let absolute = std::path::absolute(path).ok()?;
        let key = blake3::hash(absolute.as_os_str().as_encoded_bytes()).to_hex();
        Some(Self {
            path: folder.join(key.as_str()),
            stamp: stamp(file, metadata)?,
            size: metadata.len(),
        })
    }

    pub fn unchanged(&self, file: &File) -> bool {
        file.metadata().ok().and_then(|meta| stamp(file, &meta)) == Some(self.stamp)
    }

    pub fn load(&self) -> Option<Ranges> {
        let mut bytes = Vec::new();
        File::open(&self.path)
            .ok()?
            .take((MAX_INDEX_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .ok()?;
        if !(65..=MAX_INDEX_BYTES).contains(&bytes.len()) {
            return None;
        }
        let (hash, body) = bytes.split_at(32);
        if blake3::hash(body).as_bytes() != hash {
            return None;
        }
        let (stamp, ranges) = body.split_at(32);
        if self.stamp.as_bytes() != stamp {
            return None;
        }
        let (&flags, spans) = ranges.split_first()?;
        // The low bit marks SGD5 carriers. Older indexes leave the width bit
        // clear and store two u32 offsets per range.
        let width = if flags & 2 == 0 { 4 } else { 8 };
        if flags > 3 || !spans.len().is_multiple_of(2 * width) {
            return None;
        }
        let mut end_of_previous = 0;
        let mut found = Vec::with_capacity(spans.len() / (2 * width));
        let offset = |bytes: &[u8]| match width {
            4 => Some(u64::from(u32::from_le_bytes(bytes.try_into().ok()?))),
            _ => Some(u64::from_le_bytes(bytes.try_into().ok()?)),
        };
        for span in spans.chunks_exact(2 * width) {
            let start = offset(&span[..width])?;
            let end = offset(&span[width..])?;
            if start < end_of_previous || start >= end || end > self.size {
                return None;
            }
            found.push(start..end);
            end_of_previous = end;
        }
        Some(Ranges {
            packed: flags & 1 != 0,
            spans: found,
        })
    }

    pub fn save(&self, mut spans: Vec<Range<u64>>, packed: bool) -> io::Result<()> {
        spans.sort_unstable_by_key(|span| span.start);
        let mut merged: Vec<Range<u64>> = Vec::new();
        for span in spans {
            if let Some(last) = merged.last_mut()
                && span.start <= last.end.saturating_add(MAX_GAP)
            {
                last.end = last.end.max(span.end);
            } else {
                merged.push(span);
            }
        }
        let wide = merged.last().is_some_and(|span| span.end > u64::from(u32::MAX));
        let width = if wide { 8 } else { 4 };
        if merged.len() > (MAX_INDEX_BYTES - 65) / (2 * width) {
            return Ok(());
        }
        let mut body = Vec::with_capacity(33 + 2 * width * merged.len());
        body.extend_from_slice(self.stamp.as_bytes());
        body.push(u8::from(packed) | (u8::from(wide) << 1));
        for span in merged {
            body.extend_from_slice(&span.start.to_le_bytes()[..width]);
            body.extend_from_slice(&span.end.to_le_bytes()[..width]);
        }
        let directory = self.path.parent().expect("an index always has a directory");
        let mut temp = tempfile::NamedTempFile::new_in(directory)?;
        temp.write_all(blake3::hash(&body).as_bytes())?;
        temp.write_all(&body)?;
        temp.persist(&self.path)?;
        Ok(())
    }
}

fn stamp(file: &File, metadata: &Metadata) -> Option<blake3::Hash> {
    let mut hash = blake3::Hasher::new();
    hash.update(INDEX_VERSION.as_bytes());
    hash.update(&metadata.len().to_le_bytes());
    stamp_identity(file, metadata, &mut hash)?;
    Some(hash.finalize())
}

#[cfg(windows)]
fn stamp_identity(file: &File, _: &Metadata, hash: &mut blake3::Hasher) -> Option<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FILE_ID_INFO, FileBasicInfo, FileIdInfo, GetFileInformationByHandleEx,
    };

    let mut basic = FILE_BASIC_INFO::default();
    let mut id = FILE_ID_INFO::default();
    let handle = file.as_raw_handle();
    // SAFETY: the live file handle and the two output structs match the
    // information classes and cover the specified sizes.
    unsafe {
        if GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            (&raw mut basic).cast(),
            size_of_val(&basic) as u32,
        ) == 0
            || GetFileInformationByHandleEx(
                handle,
                FileIdInfo,
                (&raw mut id).cast(),
                size_of_val(&id) as u32,
            ) == 0
        {
            return None;
        }
    }
    if basic.ChangeTime == 0 || id.FileId.Identifier == [0; 16] {
        return None;
    }
    hash.update(&id.VolumeSerialNumber.to_le_bytes());
    hash.update(&id.FileId.Identifier);
    hash.update(&basic.CreationTime.to_le_bytes());
    hash.update(&basic.LastWriteTime.to_le_bytes());
    hash.update(&basic.ChangeTime.to_le_bytes());
    Some(())
}

#[cfg(unix)]
fn stamp_identity(_: &File, metadata: &Metadata, hash: &mut blake3::Hasher) -> Option<()> {
    use std::os::unix::fs::MetadataExt;
    hash.update(&metadata.dev().to_le_bytes());
    hash.update(&metadata.ino().to_le_bytes());
    hash.update(&metadata.mtime().to_le_bytes());
    hash.update(&metadata.mtime_nsec().to_le_bytes());
    hash.update(&metadata.ctime().to_le_bytes());
    hash.update(&metadata.ctime_nsec().to_le_bytes());
    Some(())
}

#[cfg(not(any(windows, unix)))]
fn stamp_identity(_: &File, _: &Metadata, _: &mut blake3::Hasher) -> Option<()> {
    None
}
