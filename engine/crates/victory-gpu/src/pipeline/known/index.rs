//! Offsets into the existing append-only pipeline and shader catalogues.
//! A preparation run builds these once so compiler processes can seek
//! directly to their work. The index contains no shader or pipeline bytes.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;

use super::{PIPELINES, Preparation, SHADERS, parse, prepare, walk_shaders};

const MAGIC: &[u8; 8] = b"CSTIDX01";
const HEADER: u64 = 24;
const PIPELINE_ROW: u64 = 28;
const SHADER_ROW: usize = 44;

struct PipelinePosition {
    offset: u64,
    size: u32,
    key: [u8; 16],
}

pub struct PreparationCatalogue {
    positions: Vec<PipelinePosition>,
}

impl PreparationCatalogue {
    pub fn open(dir: &Path) -> io::Result<Self> {
        let file = match File::open(dir.join(PIPELINES)) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Self {
                    positions: Vec::new(),
                });
            }
            Err(error) => return Err(error),
        };
        let end = file.metadata()?.len();
        let mut file = BufReader::new(file);
        let mut offset = 0u64;
        let mut positions = Vec::new();
        while end.saturating_sub(offset) >= 4 {
            let mut size = [0; 4];
            file.read_exact(&mut size)?;
            let size = u32::from_le_bytes(size);
            offset += 4;
            if u64::from(size) > end - offset {
                break; // Same incomplete tail the catalogue walker ignores.
            }
            let mut key = [0; 16];
            let key_bytes = (size as usize).min(key.len());
            file.read_exact(&mut key[..key_bytes])?;
            positions.push(PipelinePosition { offset, size, key });
            file.seek_relative(i64::from(size) - key_bytes as i64)?;
            offset += u64::from(size);
        }
        Ok(Self { positions })
    }

    pub fn keys(&self) -> Vec<String> {
        self.positions
            .iter()
            .map(|p| {
                if p.size < 16 {
                    String::new()
                } else {
                    p.key.iter().map(|b| format!("{b:02x}")).collect()
                }
            })
            .collect()
    }

    /// Writes an index for this preparation run, after selection found
    /// pending pipelines. The shader offsets match the existing last-record
    /// rule for duplicate shader keys.
    pub fn write_worker_index(&self, dir: &Path, mut index: impl Write) -> io::Result<usize> {
        // Where no shader catalogue exists yet there is no indexed work to run.
        File::open(dir.join(SHADERS))?;
        let mut shaders = BTreeMap::new();
        walk_shaders(dir, |_, hash, offset, size| {
            shaders.insert(hash, (offset, size));
        });
        index.write_all(MAGIC)?;
        index.write_all(&(self.positions.len() as u64).to_le_bytes())?;
        index.write_all(&(shaders.len() as u64).to_le_bytes())?;
        for p in &self.positions {
            index.write_all(&p.offset.to_le_bytes())?;
            index.write_all(&p.size.to_le_bytes())?;
            index.write_all(&p.key)?;
        }
        let count = shaders.len();
        for (hash, (offset, size)) in shaders {
            index.write_all(&hash)?;
            index.write_all(&offset.to_le_bytes())?;
            index.write_all(&size.to_le_bytes())?;
        }
        index.flush()?;
        Ok(count)
    }
}

fn invalid(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

pub struct WorkerCatalogue {
    index: File,
    pipelines: File,
    shaders: File,
    pipeline_count: u64,
    shader_positions: Vec<u8>,
}

impl WorkerCatalogue {
    pub fn open(dir: &Path, path: &Path) -> io::Result<Self> {
        let mut index = File::open(path)?;
        let length = index.metadata()?.len();
        let mut header = [0; HEADER as usize];
        index.read_exact(&mut header)?;
        if &header[..8] != MAGIC {
            return Err(invalid("unknown pipeline worker index"));
        }
        let pipeline_count = u64::from_le_bytes(header[8..16].try_into().unwrap());
        let shader_count = u64::from_le_bytes(header[16..].try_into().unwrap());
        let shader_start = pipeline_count
            .checked_mul(PIPELINE_ROW)
            .and_then(|n| HEADER.checked_add(n))
            .ok_or_else(|| invalid("pipeline worker index is too large"))?;
        let shader_bytes = shader_count
            .checked_mul(SHADER_ROW as u64)
            .filter(|bytes| shader_start.checked_add(*bytes) == Some(length))
            .and_then(|bytes| usize::try_from(bytes).ok())
            .ok_or_else(|| invalid("truncated pipeline worker index"))?;
        let mut shader_positions = Vec::new();
        shader_positions
            .try_reserve_exact(shader_bytes)
            .map_err(io::Error::other)?;
        shader_positions.resize(shader_bytes, 0);
        index.seek(SeekFrom::Start(shader_start))?;
        index.read_exact(&mut shader_positions)?;
        Ok(Self {
            index,
            pipelines: File::open(dir.join(PIPELINES))?,
            shaders: File::open(dir.join(SHADERS))?,
            pipeline_count,
            shader_positions,
        })
    }

    fn pipeline(&mut self, number: usize) -> io::Result<Vec<u8>> {
        if number as u64 >= self.pipeline_count {
            return Err(invalid("pipeline worker received an unknown record"));
        }
        self.index
            .seek(SeekFrom::Start(HEADER + number as u64 * PIPELINE_ROW))?;
        let mut row = [0; PIPELINE_ROW as usize];
        self.index.read_exact(&mut row)?;
        let offset = u64::from_le_bytes(row[..8].try_into().unwrap());
        let size = u32::from_le_bytes(row[8..12].try_into().unwrap());
        let header = offset
            .checked_sub(4)
            .ok_or_else(|| invalid("invalid pipeline offset"))?;
        self.pipelines.seek(SeekFrom::Start(header))?;
        let mut length = [0; 4];
        self.pipelines.read_exact(&mut length)?;
        if u32::from_le_bytes(length) != size {
            return Err(invalid("pipeline catalogue changed during preparation"));
        }
        let data = read_record(&mut self.pipelines, offset, size)?;
        if size >= 16 && data[..16] != row[12..] {
            return Err(invalid("pipeline catalogue key changed during preparation"));
        }
        Ok(data)
    }

    fn shader(&mut self, hash: &[u8; 32]) -> io::Result<Option<Vec<u8>>> {
        let rows = self.shader_positions.as_chunks::<SHADER_ROW>().0;
        let Ok(position) = rows.binary_search_by(|row| row[..32].cmp(hash)) else {
            return Ok(None);
        };
        let row = &rows[position];
        let offset = u64::from_le_bytes(row[32..40].try_into().unwrap());
        let size = u32::from_le_bytes(row[40..].try_into().unwrap());
        let header = offset
            .checked_sub(37)
            .ok_or_else(|| invalid("invalid shader offset"))?;
        self.shaders.seek(SeekFrom::Start(header))?;
        let mut saved = [0; 37];
        self.shaders.read_exact(&mut saved)?;
        if saved[1..33] != hash[..] || u32::from_le_bytes(saved[33..].try_into().unwrap()) != size {
            return Err(invalid("shader catalogue changed during preparation"));
        }
        read_record(&mut self.shaders, offset, size).map(Some)
    }
}

/// The caller has read the record header and the cursor is at `offset`.
fn read_record(file: &mut File, offset: u64, size: u32) -> io::Result<Vec<u8>> {
    if offset
        .checked_add(u64::from(size))
        .is_none_or(|end| end > file.metadata().map_or(0, |m| m.len()))
    {
        return Err(invalid("truncated preparation catalogue record"));
    }
    let mut data = Vec::new();
    data.try_reserve_exact(size as usize)
        .map_err(io::Error::other)?;
    data.resize(size as usize, 0);
    file.read_exact(&mut data)?;
    Ok(data)
}

pub fn make_indexed(
    dir: &Path,
    index: &Path,
    which: &[usize],
    each: impl FnMut(usize, Option<(f64, Preparation)>),
) -> io::Result<()> {
    WorkerCatalogue::open(dir, index)?.make(which, each)
}

impl WorkerCatalogue {
    /// Make another batch using the same validated index and catalogue files.
    pub fn make(
        &mut self,
        which: &[usize],
        mut each: impl FnMut(usize, Option<(f64, Preparation)>),
    ) -> io::Result<()> {
        for &number in which {
            let entry = self.pipeline(number)?;
            let began = std::time::Instant::now();
            let mut read_error = None;
            let pipeline = parse(&entry, &mut |hash| match self.shader(hash) {
                Ok(data) => data,
                Err(error) => {
                    read_error = Some(error);
                    None
                }
            });
            if let Some(error) = read_error {
                return Err(error);
            }
            each(number, None);
            let made = prepare(pipeline);
            each(number, Some((began.elapsed().as_secs_f64() * 1000.0, made)));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipeline(out: &mut Vec<u8>, key: u8, body: &[u8]) {
        out.extend_from_slice(&(16 + body.len() as u32).to_le_bytes());
        out.extend([key; 16]);
        out.extend_from_slice(body);
    }

    fn shader(out: &mut Vec<u8>, hash: u8, body: &[u8]) {
        out.push(5); // Compute stage.
        out.extend([hash; 32]);
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(body);
    }

    #[test]
    fn persistent_warm_catalogue_validates_records_again_in_later_batches() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut pipelines = Vec::new();
        pipeline(&mut pipelines, 1, &[0]);
        let next = pipelines.len();
        pipeline(&mut pipelines, 2, &[0]);
        std::fs::write(root.join(PIPELINES), &pipelines).unwrap();
        File::create(root.join(SHADERS)).unwrap();
        let path = root.join("index");
        PreparationCatalogue::open(root).unwrap().write_worker_index(root, File::create(&path).unwrap()).unwrap();
        let mut worker = WorkerCatalogue::open(root, &path).unwrap();
        let mut seen = Vec::new();
        worker.make(&[0], |index, outcome| seen.push((index, outcome.map(|(_, result)| result)))).unwrap();
        assert_eq!(seen, [(0, None), (0, Some(Preparation::Retry))]);

        // Mutate the second entry in place, while the reused worker still
        // holds its read handle and the original catalogue offsets.
        let mut file = File::options().write(true).open(root.join(PIPELINES)).unwrap();
        file.seek(SeekFrom::Start((next + 4) as u64)).unwrap();
        file.write_all(&[9]).unwrap();
        assert!(worker.make(&[1], |_, _| panic!("changed entry must never start")).unwrap_err().to_string().contains("key changed"));
    }

    #[test]
    fn worker_seeks_to_selected_records_and_rejects_replaced_catalogue() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut pipelines = Vec::new();
        pipeline(&mut pipelines, 1, b"first pipeline");
        pipeline(&mut pipelines, 2, b"second pipeline");
        pipelines.extend_from_slice(&100u32.to_le_bytes()); // Torn tail.
        std::fs::write(root.join(PIPELINES), &pipelines).unwrap();
        let mut shaders = Vec::new();
        shader(&mut shaders, 9, b"stale duplicate");
        shader(&mut shaders, 7, b"other shader");
        shader(&mut shaders, 9, b"most recent record");
        std::fs::write(root.join(SHADERS), &shaders).unwrap();

        let catalogue = PreparationCatalogue::open(root).unwrap();
        assert_eq!(catalogue.keys(), super::super::keys(root));
        let path = root.join("index");
        assert_eq!(
            catalogue
                .write_worker_index(root, File::create(&path).unwrap())
                .unwrap(),
            2
        );
        let mut worker = WorkerCatalogue::open(root, &path).unwrap();
        assert_eq!(&worker.pipeline(1).unwrap()[16..], b"second pipeline");
        assert_eq!(&worker.pipeline(0).unwrap()[16..], b"first pipeline");
        assert!(worker.pipeline(2).is_err());
        assert_eq!(
            &worker.shader(&[9; 32]).unwrap().unwrap(),
            b"most recent record"
        );
        assert!(worker.shader(&[1; 32]).unwrap().is_none());
        drop(worker);

        pipelines[4] = 17;
        std::fs::write(root.join(PIPELINES), &pipelines).unwrap();
        let mut worker = WorkerCatalogue::open(root, &path).unwrap();
        assert!(
            worker
                .pipeline(0)
                .unwrap_err()
                .to_string()
                .contains("key changed")
        );
        let index = File::options().write(true).open(&path).unwrap();
        index.set_len(HEADER).unwrap();
        assert!(WorkerCatalogue::open(root, &path).is_err());
    }
}
