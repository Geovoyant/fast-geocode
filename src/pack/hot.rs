use std::{
    fs::File,
    os::{fd::AsRawFd, unix::fs::FileExt},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::JoinHandle,
};

use xxhash_rust::xxh3::xxh3_64;

use crate::{
    container::{Container, PAGE_BYTES, PAGES_PER_READ, Pages},
    error::{IoPathExt, Result},
};

const MAGIC: &[u8; 8] = b"FGHOT\x00\x00\x01";
const HEADER_BYTES: usize = 24;
const RUN_BYTES: usize = 8;
const READS_AT_ONCE: usize = 4;

pub(crate) struct Hot {
    container: Container,
    path: PathBuf,
    loading: JoinHandle<()>,
    refused: AtomicBool,
}

impl Hot {
    pub(crate) fn load(container: &Container, pack: &Path, room: u64) -> Result<Arc<Self>> {
        let path = pack.with_added_extension("hot");
        let runs = std::fs::read(&path)
            .ok()
            .and_then(|bytes| decode(&bytes, container.fingerprint()))
            .unwrap_or_default();
        let file = File::open(pack).at("failed to open", pack)?;
        let loading = std::thread::Builder::new()
            .name("hot-pages".into())
            .spawn(move || read(&file, &runs, room))?;
        Ok(Arc::new(Self {
            container: container.clone(),
            path,
            loading,
            refused: AtomicBool::new(false),
        }))
    }

    pub(crate) fn save(&self) {
        if !self.loading.is_finished() || self.refused.load(Ordering::Relaxed) {
            return;
        }
        if let Err(error) = self.write() {
            self.refused.store(true, Ordering::Relaxed);
            eprintln!("A restart will begin with a cold Pack: {error}");
        }
    }

    fn write(&self) -> Result<()> {
        let Some(runs) = self.container.resident_pages()? else {
            return Ok(());
        };
        let pending = self
            .path
            .with_added_extension(uuid::Uuid::new_v4().to_string());
        std::fs::write(&pending, encode(&runs, self.container.fingerprint()))
            .at("failed to write", &pending)
            .and_then(|()| {
                std::fs::rename(&pending, &self.path).at("failed to replace", &self.path)
            })
            .inspect_err(|_| {
                let _ = std::fs::remove_file(&pending);
            })
    }
}

fn read(file: &File, runs: &[Pages], room: u64) {
    // SAFETY: `file` is open, and the call changes only how far ahead it reads.
    unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_RANDOM) };
    let mut pages = room / PAGE_BYTES as u64;
    let held = runs
        .iter()
        .take_while(|run| {
            let left = pages.checked_sub(u64::from(run.count));
            pages = left.unwrap_or(0);
            left.is_some()
        })
        .count();
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..READS_AT_ONCE {
            scope.spawn(|| {
                let mut bytes = vec![0; PAGES_PER_READ as usize * PAGE_BYTES];
                while let Some(run) = runs[..held].get(next.fetch_add(1, Ordering::Relaxed)) {
                    let len = (run.count as usize * PAGE_BYTES).min(bytes.len());
                    let _ =
                        file.read_at(&mut bytes[..len], u64::from(run.first) * PAGE_BYTES as u64);
                }
            });
        }
    });
}

fn encode(runs: &[Pages], fingerprint: u64) -> Vec<u8> {
    let body = runs
        .iter()
        .flat_map(|run| [run.first, run.count])
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    let mut bytes = Vec::with_capacity(HEADER_BYTES + body.len());
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&fingerprint.to_le_bytes());
    bytes.extend_from_slice(&xxh3_64(&body).to_le_bytes());
    bytes.extend_from_slice(&body);
    bytes
}

fn decode(bytes: &[u8], fingerprint: u64) -> Option<Vec<Pages>> {
    let (header, body) = bytes.split_at_checked(HEADER_BYTES)?;
    let expected = [
        &MAGIC[..],
        &fingerprint.to_le_bytes(),
        &xxh3_64(body).to_le_bytes(),
    ]
    .concat();
    let (runs, rest) = body.as_chunks::<RUN_BYTES>();
    (header == expected && rest.is_empty()).then(|| {
        runs.iter()
            .map(|run| {
                let [a, b, c, d, e, f, g, h] = *run;
                Pages {
                    first: u32::from_le_bytes([a, b, c, d]),
                    count: u32::from_le_bytes([e, f, g, h]),
                }
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_read_back_only_whole_and_for_its_own_pack() {
        let runs =
            [(3, 1), (90, 32), (u32::MAX - 1, 1)].map(|(first, count)| Pages { first, count });
        let bytes = encode(&runs, 7);
        assert_eq!(decode(&bytes, 7).as_deref(), Some(&runs[..]));
        assert_eq!(decode(&bytes, 8), None);
        for cut in 0..bytes.len() {
            assert_eq!(decode(&bytes[..cut], 7), None, "{cut}");
        }
        let mut damaged = bytes;
        damaged[HEADER_BYTES] ^= 1;
        assert_eq!(decode(&damaged, 7), None);
    }
}
