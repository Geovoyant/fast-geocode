use std::{io::Write, marker::PhantomData, path::PathBuf, sync::Arc};

use memmap2::{Advice, Mmap};
use serde::{Deserialize, Serialize};

use crate::{
    error::{Error, Result},
    extsort::{Scratch, ScratchFile, mapped},
    memory::{Budget, Reservation},
    util::codec::{get_u32, get_u64, put_u64},
};

const EXPECTED_BUCKETS: usize = 4096;
const MIN_BUFFER_BYTES: usize = 16 << 10;
const MAX_BUFFER_BYTES: usize = 64 << 10;
const MAX_ITEM_BYTES: usize = 40;

pub(super) trait Item: Copy + Default {
    const LABEL: &'static str;

    fn bucket(&self) -> u32;
    fn put(&self, last: &Self, out: &mut Vec<u8>);
    fn get(last: &Self, input: &mut &[u8]) -> Result<Self>;
}

#[derive(Debug, Clone, Copy)]
struct Block {
    bucket: u32,
    bytes: u32,
    offset: u64,
}

#[derive(Debug, Default)]
struct Open<T> {
    bytes: Vec<u8>,
    last: T,
}

#[derive(Debug)]
pub(super) struct BucketWriter<T> {
    file: ScratchFile,
    open: Vec<Open<T>>,
    blocks: Vec<Block>,
    buffer_bytes: usize,
    memory: Reservation,
}

impl<T: Item> BucketWriter<T> {
    pub(super) fn create(scratch: &Arc<Scratch>, memory: &Arc<Budget>) -> Result<Self> {
        Ok(Self {
            file: ScratchFile::create_numbered(scratch, T::LABEL, T::LABEL)?,
            open: Vec::new(),
            blocks: Vec::new(),
            buffer_bytes: (memory.limit() / 4 / EXPECTED_BUCKETS)
                .clamp(MIN_BUFFER_BYTES, MAX_BUFFER_BYTES),
            memory: Reservation::empty(memory),
        })
    }

    pub(super) fn push(&mut self, item: T) -> Result<()> {
        let bucket = item.bucket();
        let at = bucket as usize;
        if at >= self.open.len() {
            self.open.resize_with(at + 1, Open::default);
        }
        let open = &mut self.open[at];
        if open.bytes.capacity() == 0 {
            self.memory.force_grow(self.buffer_bytes);
            open.bytes.reserve_exact(self.buffer_bytes);
        }
        item.put(&open.last, &mut open.bytes);
        open.last = item;
        if open.bytes.len() + MAX_ITEM_BYTES > self.buffer_bytes {
            Self::flush(&mut self.file, &mut self.blocks, bucket, open)?;
        }
        Ok(())
    }

    fn flush(
        file: &mut ScratchFile,
        blocks: &mut Vec<Block>,
        bucket: u32,
        open: &mut Open<T>,
    ) -> Result<()> {
        blocks.push(Block {
            bucket,
            bytes: u32::try_from(open.bytes.len())?,
            offset: file.bytes(),
        });
        file.write_all(&open.bytes)?;
        open.bytes.clear();
        open.last = T::default();
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<BucketFile<T>> {
        for (bucket, open) in self.open.iter_mut().enumerate() {
            if !open.bytes.is_empty() {
                let bucket = u32::try_from(bucket)?;
                Self::flush(&mut self.file, &mut self.blocks, bucket, open)?;
            }
        }
        self.blocks
            .sort_unstable_by_key(|block| (block.bucket, block.offset));
        let index = self.file.bytes();
        let mut bytes = Vec::new();
        for block in &self.blocks {
            put_u64(&mut bytes, u64::from(block.bucket));
            put_u64(&mut bytes, u64::from(block.bytes));
            put_u64(&mut bytes, block.offset);
        }
        self.file.write_all(&bytes)?;
        BucketFile::open(self.file, self.blocks, index)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BucketState {
    name: String,
    bytes: u64,
    index: u64,
}

impl BucketState {
    pub(super) fn file(&self, scratch: &Scratch) -> PathBuf {
        scratch.path().join(&self.name)
    }
}

#[derive(Debug)]
pub(super) struct BucketFile<T> {
    map: Option<Mmap>,
    file: ScratchFile,
    blocks: Vec<Block>,
    index: u64,
    item: PhantomData<T>,
}

impl<T: Item> BucketFile<T> {
    fn open(file: ScratchFile, blocks: Vec<Block>, index: u64) -> Result<Self> {
        let map = mapped(&file)?;
        if let Some(map) = &map {
            let _ = map.advise(Advice::Random);
        }
        Ok(Self {
            map,
            file,
            blocks,
            index,
            item: PhantomData,
        })
    }

    pub(super) fn state(&self) -> BucketState {
        BucketState {
            name: self.file.name(),
            bytes: self.file.bytes(),
            index: self.index,
        }
    }

    pub(super) fn restore(scratch: &Arc<Scratch>, state: &BucketState) -> Result<Self> {
        let file = ScratchFile::reopen(scratch, T::LABEL, &state.name, state.bytes)?;
        let mut file = Self::open(file, Vec::new(), state.index)?;
        let damaged = || Error::Decode("a bucket file's index is damaged");
        let bytes = file.map.as_deref().unwrap_or_default();
        let mut input = bytes
            .get(usize::try_from(state.index)?..)
            .ok_or_else(damaged)?;
        while !input.is_empty() {
            let block = Block {
                bucket: get_u32(&mut input)?,
                bytes: get_u32(&mut input)?,
                offset: get_u64(&mut input)?,
            };
            if block
                .offset
                .checked_add(u64::from(block.bytes))
                .is_none_or(|end| end > state.index)
            {
                return Err(damaged());
            }
            file.blocks.push(block);
        }
        if !file.blocks.is_sorted_by_key(|block| block.bucket) {
            return Err(damaged());
        }
        Ok(file)
    }

    pub(super) fn written_bytes(&self) -> u64 {
        self.index
    }

    pub(super) fn buckets(&self) -> impl Iterator<Item = u32> {
        self.blocks
            .chunk_by(|one, next| one.bucket == next.bucket)
            .map(|blocks| blocks[0].bucket)
    }

    pub(super) fn bucket(&self, bucket: u32) -> Vec<&[u8]> {
        let start = self.blocks.partition_point(|block| block.bucket < bucket);
        let Some(map) = &self.map else {
            return Vec::new();
        };
        self.blocks[start..]
            .iter()
            .take_while(|block| block.bucket == bucket)
            .map(|block| {
                let (offset, bytes) = (block.offset as usize, block.bytes as usize);
                let _ = map.advise_range(Advice::WillNeed, offset, bytes);
                &map[offset..offset + bytes]
            })
            .collect()
    }
}

pub(super) fn items<T: Item>(mut input: &[u8]) -> impl Iterator<Item = Result<T>> {
    let mut last = T::default();
    std::iter::from_fn(move || {
        if input.is_empty() {
            return None;
        }
        let item = T::get(&last, &mut input);
        match &item {
            Ok(item) => last = *item,
            Err(_) => input = &[],
        }
        Some(item)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        test_support::TempDir,
        util::codec::{get_i64, put_i64},
    };

    #[derive(Debug, Clone, Copy, Default, PartialEq)]
    struct Number(i64);

    impl Item for Number {
        const LABEL: &'static str = "numbers";

        fn bucket(&self) -> u32 {
            (self.0 % 7) as u32
        }

        fn put(&self, last: &Self, out: &mut Vec<u8>) {
            put_i64(out, self.0 - last.0);
        }

        fn get(last: &Self, input: &mut &[u8]) -> Result<Self> {
            Ok(Self(last.0 + get_i64(input)?))
        }
    }

    fn read(file: &BucketFile<Number>, bucket: u32) -> Vec<i64> {
        file.bucket(bucket)
            .into_iter()
            .flat_map(items::<Number>)
            .map(|number| number.expect("number").0)
            .collect()
    }

    #[test]
    fn a_bucket_reads_back_in_the_order_it_was_written_and_after_a_restart() {
        let dir = TempDir::new("buckets");
        let scratch = Scratch::create(dir.join("scratch")).expect("scratch");
        let memory = Budget::new(0);
        let mut writer = BucketWriter::create(&scratch, &memory).expect("writer");
        for number in (0..200_000).rev().filter(|number| number % 7 != 3) {
            writer.push(Number(number)).expect("push");
        }
        let file = writer.finish().expect("finish");
        assert_eq!(memory.used(), 0);
        assert!(file.blocks.len() > 6, "buckets span blocks");
        let restored = BucketFile::restore(&scratch, &file.state()).expect("restore");
        for file in [&file, &restored] {
            assert_eq!(file.buckets().collect::<Vec<_>>(), [0, 1, 2, 4, 5, 6]);
            for bucket in 0..8 {
                let expected = (0..200_000)
                    .rev()
                    .filter(|number| number % 7 == i64::from(bucket) && bucket != 3)
                    .collect::<Vec<_>>();
                assert_eq!(read(file, bucket), expected, "{bucket}");
            }
        }
        let cut = BucketState {
            index: file.index - 1,
            ..file.state()
        };
        assert!(BucketFile::<Number>::restore(&scratch, &cut).is_err());
    }

    #[test]
    fn an_empty_file_has_no_buckets() {
        let dir = TempDir::new("no-buckets");
        let scratch = Scratch::create(dir.join("scratch")).expect("scratch");
        let writer = BucketWriter::<Number>::create(&scratch, &Budget::new(0)).expect("writer");
        let file = writer.finish().expect("finish");
        assert_eq!(file.buckets().count(), 0);
        assert!(file.bucket(0).is_empty());
    }
}
