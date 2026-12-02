//! File ranges found by a complete shader scan. No shader bytes are saved
//! here. Re-reading just the ranges lets the real translation cache decide
//! what is still usable under the current translator and GPU settings.

use std::fs::{File, Metadata};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::shader::Source;

// Change the version when the set of recognized source records changes.
const INDEX_VERSION: &str = "coastline shader source ranges v1";
const MAX_INDEX_BYTES: usize = 8 << 20;
const MAX_GAP: usize = 16 << 10;

pub(crate) struct FileIndex {
    path: PathBuf,
    stamp: blake3::Hash,
    size: u64,
}

pub(crate) struct Ranges {
    pub packed: bool,
    spans: Vec<Range<u32>>,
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
        let (&packed, spans) = ranges.split_first()?;
        if packed > 1 || !spans.len().is_multiple_of(8) {
            return None;
        }
        let mut end_of_previous = 0;
        let mut found = Vec::with_capacity(spans.len() / 8);
        for span in spans.chunks_exact(8) {
            let start = u32::from_le_bytes(span[..4].try_into().ok()?);
            let end = u32::from_le_bytes(span[4..].try_into().ok()?);
            if start < end_of_previous || start >= end || u64::from(end) > self.size {
                return None;
            }
            found.push(start..end);
            end_of_previous = end;
        }
        Some(Ranges {
            packed: packed == 1,
            spans: found,
        })
    }

    pub fn save(&self, sources: &[Source<'_>], packed: bool) -> io::Result<()> {
        let mut spans: Vec<_> = sources.iter().map(Source::file_range).collect();
        spans.sort_unstable_by_key(|span| span.start);
        let mut merged: Vec<Range<usize>> = Vec::new();
        for span in spans {
            if let Some(last) = merged.last_mut()
                && span.start <= last.end.saturating_add(MAX_GAP)
            {
                last.end = last.end.max(span.end);
            } else {
                merged.push(span);
            }
        }
        if merged.len() > (MAX_INDEX_BYTES - 65) / 8 || self.size > u64::from(u32::MAX) {
            return Ok(());
        }
        let mut body = Vec::with_capacity(33 + 8 * merged.len());
        body.extend_from_slice(self.stamp.as_bytes());
        body.push(u8::from(packed));
        for span in merged {
            body.extend_from_slice(&(span.start as u32).to_le_bytes());
            body.extend_from_slice(&(span.end as u32).to_le_bytes());
        }
        let directory = self.path.parent().expect("an index always has a directory");
        let mut temp = tempfile::NamedTempFile::new_in(directory)?;
        temp.write_all(blake3::hash(&body).as_bytes())?;
        temp.write_all(&body)?;
        temp.persist(&self.path)?;
        Ok(())
    }
}

impl Ranges {
    pub fn read(&self, file: &mut File) -> io::Result<Vec<Vec<u8>>> {
        let mut blocks = Vec::with_capacity(self.spans.len());
        for span in &self.spans {
            file.seek(SeekFrom::Start(u64::from(span.start)))?;
            let mut block = vec![0u8; (span.end - span.start) as usize];
            file.read_exact(&mut block)?;
            blocks.push(block);
        }
        Ok(blocks)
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
