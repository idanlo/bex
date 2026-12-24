//! Unpacking the blocks of an xz file on several threads.
//!
//! `xz` packs large files in blocks that don't need each other (24 MB each by default since 5.6), and lists their sizes
//! at the end. The list says beforehand how much memory it takes to have several of them in the air, and files where
//! that is too much are unpacked from the start to the end by one thread, which needs no more than a dictionary. The
//! reader for several threads in lzma-rust2 has no such limit: it keeps every block that is ready before its turn.

use std::{
    collections::VecDeque,
    io::{self, BufReader, Read},
    ops::Range,
    panic::{AssertUnwindSafe, catch_unwind},
    thread::{self, JoinHandle},
    vec,
};

use crossbeam_channel::{Receiver, Sender, unbounded};
use lzma_rust2::XzReader;

use crate::{
    error::{damaged, into_io},
    format::DECODER_MEMORY,
    source::Section,
};

/// What blocks that are unpacked at the same time may take together: their data and as much again for the dictionaries.
const MEMORY: u64 = 256 << 20;
/// More threads than this wait for the disk or for whoever takes the data.
const THREADS: usize = 4;
/// Smaller blocks aren't worth a thread each.
const WORTH_A_THREAD: u64 = 64 * 1024;
/// A list of blocks that is longer than this belongs to no honest file. That one takes the slow way.
const LONGEST_LIST: u64 = 2 << 20;
/// How much a thread unpacks before it passes it on.
const PART: u64 = 1 << 20;

const HEADER: usize = 12;
const MAGIC: [u8; 6] = [0xFD, b'7', b'z', b'X', b'Z', 0];

/// The decoder for a whole file of one or more streams.
pub(crate) fn decoder(file: Section, threads: usize) -> Box<dyn Read + Send> {
    if threads > 1
        && let Some(blocks) = blocks(&file)
        && let Some(parallel) = Parallel::new(&file, blocks, threads)
    {
        return Box::new(parallel);
    }
    Box::new(reader(BufReader::with_capacity(256 * 1024, file), true))
}

fn reader<R: Read>(from: R, streams: bool) -> XzReader<R> {
    XzReader::new_mem_limit(from, streams, (DECODER_MEMORY / 1024) as u32)
}

#[derive(Debug, PartialEq)]
struct Block {
    /// The first bytes of its stream, which say how the data is checked.
    header: [u8; HEADER],
    /// Where it is in the file, with its padding.
    at: Range<u64>,
    /// The size that the list gives, without the padding.
    packed: u64,
    size: u64,
}

/// All blocks of a file in their order. `None` if the lists at the ends of the streams don't say. Then reading the file
/// from the start tells what is wrong with it.
fn blocks(file: &Section) -> Option<Vec<Block>> {
    let read = |at: u64, len: usize| {
        let mut bytes = vec![0; len];
        let part = file.clone().part(Some(at..at.checked_add(len as u64)?));
        (part.len() == len as u64).then_some(())?;
        { part }.read_exact(&mut bytes).ok()?;
        Some(bytes)
    };
    let mut all = Vec::new();
    let mut end = file.len();
    let mut lists = 0;
    while end > 0 {
        let footer = read(end.checked_sub(HEADER as u64)?, HEADER)?;
        if footer[8..] == [0; 4] {
            // Streams may have zeros between them, in fours.
            lists += 4;
            end -= 4;
            (lists <= LONGEST_LIST).then_some(())?;
            continue;
        }
        let (sum, fields) = footer[..10].split_first_chunk::<4>()?;
        let is_footer =
            footer.ends_with(b"YZ") && crc32fast::hash(fields) == u32::from_le_bytes(*sum);
        is_footer.then_some(())?;
        let len = (u64::from(u32::from_le_bytes(*fields.first_chunk()?)) + 1) * 4;
        lists += len;
        (lists <= LONGEST_LIST).then_some(())?;
        let list_at = end.checked_sub(HEADER as u64 + len)?;
        let list = parse(&read(list_at, len as usize)?)?;

        let padded = |packed: u64| packed.checked_next_multiple_of(4);
        let sizes = list.iter().map(|(packed, _)| padded(*packed));
        let total = sizes
            .sum::<Option<u64>>()
            .filter(|total| *total <= list_at)?;
        let start = list_at.checked_sub(total)?.checked_sub(HEADER as u64)?;
        let header: [u8; HEADER] = read(start, HEADER)?.try_into().ok()?;
        (header[..6] == MAGIC && header[6..8] == fields[4..6]).then_some(())?;
        // From the back, like the streams.
        let mut at = list_at;
        for (packed, size) in list.into_iter().rev() {
            let start = at - padded(packed)?;
            all.push(Block {
                header,
                at: start..at,
                packed,
                size,
            });
            at = start;
        }
        end = start;
    }
    all.reverse();
    Some(all)
}

/// Reads the list at the end of a stream: for each block its packed size and its size.
fn parse(list: &[u8]) -> Option<Vec<(u64, u64)>> {
    let (content, sum) = list.split_last_chunk::<4>()?;
    (crc32fast::hash(content) == u32::from_le_bytes(*sum)).then_some(())?;
    let mut left = content.strip_prefix(&[0])?;
    let count = number(&mut left)?;
    // Every block takes two bytes or more, so a count from nowhere reserves nothing.
    (count <= left.len() as u64 / 2).then_some(())?;
    let mut blocks = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let (packed, size) = (number(&mut left)?, number(&mut left)?);
        (packed > 0).then_some(())?;
        blocks.push((packed, size));
    }
    (left.len() < 4 && left.iter().all(|b| *b == 0)).then_some(blocks)
}

/// Seven bits per byte, the lowest first. The top bit says that more follow.
fn number(from: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..63).step_by(7) {
        let (byte, rest) = from.split_first()?;
        *from = rest;
        value |= u64::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

fn write_number(mut value: u64, to: &mut Vec<u8>) {
    while value >= 0x80 {
        to.push(value as u8 | 0x80);
        value >>= 7;
    }
    to.push(value as u8);
}

/// The end of a stream that holds only this block. With it, a block can be read like a file of its own, and everything
/// about it is checked.
fn end_of_stream(block: &Block) -> Vec<u8> {
    let mut end = vec![0, 1];
    write_number(block.packed, &mut end);
    write_number(block.size, &mut end);
    end.resize(end.len().next_multiple_of(4), 0);
    end.extend(crc32fast::hash(&end).to_le_bytes());
    let mut fields = (end.len() as u32 / 4 - 1).to_le_bytes().to_vec();
    fields.extend(&block.header[6..8]);
    end.extend(crc32fast::hash(&fields).to_le_bytes());
    end.extend(fields);
    end.extend(b"YZ");
    end
}

/// An empty part is the end of a block.
type Part = io::Result<Vec<u8>>;

struct Running {
    parts: Receiver<Part>,
    thread: JoinHandle<()>,
}

struct Parallel {
    file: Section,
    waiting: vec::IntoIter<Block>,
    /// In the order of the file. The first one is being read.
    running: VecDeque<Running>,
    at_once: usize,
    part: Vec<u8>,
    position: usize,
}

/// How many blocks may be in the air at the same time.
fn at_once(blocks: &[Block], threads: usize) -> usize {
    let largest = blocks.iter().map(|block| block.size).max().unwrap_or(0);
    let fit = MEMORY / largest.saturating_mul(2).max(1);
    threads.min(THREADS).min(blocks.len()).min(fit as usize)
}

impl Parallel {
    /// `None` if one thread is the better choice.
    fn new(file: &Section, blocks: Vec<Block>, threads: usize) -> Option<Self> {
        let at_once = at_once(&blocks, threads);
        let total = blocks.iter().map(|b| b.size).fold(0, u64::saturating_add);
        let worth_it = at_once > 1 && total / blocks.len() as u64 >= WORTH_A_THREAD;
        worth_it.then(|| Self {
            file: file.clone(),
            waiting: blocks.into_iter(),
            running: VecDeque::new(),
            at_once,
            part: Vec::new(),
            position: 0,
        })
    }

    fn start(&self, block: Block) -> io::Result<Running> {
        let file = self.file.clone().part(Some(block.at.clone()));
        // It never fills up with more than the block, whose size was counted.
        let (send, parts) = unbounded();
        let thread = thread::Builder::new()
            .name("bex-archive-xz".into())
            .spawn(move || {
                let end = catch_unwind(AssertUnwindSafe(|| unpack(&block, file, &send)))
                    .unwrap_or_else(|_| Err(into_io(damaged("the decoder failed"))));
                let _ = send.send(end.map(|()| Vec::new()));
            })?;
        Ok(Running { parts, thread })
    }
}

fn unpack(block: &Block, file: Section, to: &Sender<Part>) -> io::Result<()> {
    let end = end_of_stream(block);
    let file = BufReader::with_capacity(256 * 1024, file);
    let mut reader = reader(block.header.chain(file).chain(&end[..]), false);
    let mut left = block.size;
    while left > 0 {
        let mut part = Vec::with_capacity(PART.min(left) as usize);
        (&mut reader).take(PART.min(left)).read_to_end(&mut part)?;
        if part.is_empty() {
            // The reader doesn't compare the size with its list.
            return Err(into_io(damaged("a block is smaller than declared")));
        }
        left -= part.len() as u64;
        if to.send(Ok(part)).is_err() {
            return Ok(()); // nobody reads any more
        }
    }
    // Reading the end compares the checksum.
    if reader.read(&mut [0])? > 0 {
        return Err(into_io(damaged("a block is larger than declared")));
    }
    Ok(())
}

impl Read for Parallel {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.position == self.part.len() && !buf.is_empty() {
            while self.running.len() < self.at_once
                && let Some(block) = self.waiting.next()
            {
                let running = self.start(block)?;
                self.running.push_back(running);
            }
            let Some(first) = self.running.front() else {
                return Ok(0);
            };
            // A thread says how it ended, whatever happens. After an error there is nothing more to hear.
            let part = first.parts.recv();
            self.part = part.unwrap_or_else(|_| Err(into_io(damaged("a block is damaged"))))?;
            self.position = 0;
            if self.part.is_empty()
                && let Some(done) = self.running.pop_front()
            {
                let _ = done.thread.join();
            }
        }
        let n = buf.len().min(self.part.len() - self.position);
        buf[..n].copy_from_slice(&self.part[self.position..][..n]);
        self.position += n;
        Ok(n)
    }
}

impl Drop for Parallel {
    fn drop(&mut self) {
        // The threads end at their next part. Waiting for it means that nobody holds the file open afterwards.
        let running = self.running.drain(..);
        let threads: Vec<_> = running.map(|running| running.thread).collect();
        for thread in threads {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{from_decoder, is_damaged};
    use lzma_rust2::{CheckType, XzOptions, XzWriter};
    use std::{io::Write, num::NonZeroU64, sync::Arc};

    fn data(len: u32) -> Vec<u8> {
        let words = (0..len / 4).map(|i| (i / 5).wrapping_mul(0x9E37_79B9));
        words.flat_map(u32::to_le_bytes).collect()
    }

    fn pack(data: &[u8], block: u64, check: CheckType) -> Vec<u8> {
        let mut options = XzOptions::with_preset(0);
        options.set_block_size(NonZeroU64::new(block));
        options.set_check_sum_type(check);
        let mut writer = XzWriter::new(Vec::new(), options).unwrap();
        writer.write_all(data).unwrap();
        writer.finish().unwrap()
    }

    fn section(data: &[u8]) -> Section {
        Section::all(Arc::new(data.to_vec()))
    }

    fn unpack(packed: &[u8]) -> io::Result<Vec<u8>> {
        let mut all = Vec::new();
        decoder(section(packed), 4).read_to_end(&mut all)?;
        Ok(all)
    }

    #[test]
    fn blocks_are_unpacked_in_their_order() {
        let data = data(3 << 20);
        for check in [
            CheckType::None,
            CheckType::Crc32,
            CheckType::Crc64,
            CheckType::Sha256,
        ] {
            let mut packed = pack(&data, 256 << 10, check);
            let list = blocks(&section(&packed)).unwrap();
            assert_eq!(list.len(), 12, "{check:?}");
            assert_eq!(at_once(&list, 8), 4);
            assert_eq!(unpack(&packed).unwrap(), data, "{check:?}");

            // Streams with zeros between them and at the end, an empty one, and one with another check.
            packed.extend([0; 8]);
            packed.extend(pack(b"", 256 << 10, check));
            packed.extend(pack(&data[..600_000], 256 << 10, CheckType::Crc32));
            packed.extend([0; 4]);
            assert_eq!(blocks(&section(&packed)).unwrap().len(), 15);
            assert_eq!(
                unpack(&packed).unwrap(),
                [&data[..], &data[..600_000]].concat()
            );
        }
        for few in [&b""[..], b"x", &data[..100_000]] {
            assert_eq!(
                unpack(&pack(few, 256 << 10, CheckType::Crc64)).unwrap(),
                few
            );
        }
    }

    #[test]
    fn only_as_many_blocks_as_the_memory_allows() {
        let of = |sizes: &[u64]| -> Vec<Block> {
            let block = |size: &u64| Block {
                header: [0; HEADER],
                at: 0..0,
                packed: 1,
                size: *size,
            };
            sizes.iter().map(block).collect()
        };
        const MB: u64 = 1 << 20;
        assert_eq!(at_once(&of(&[24 * MB; 20]), 8), 4); // xz -6
        assert_eq!(at_once(&of(&[24 * MB; 20]), 2), 2);
        assert_eq!(at_once(&of(&[64 * MB; 20]), 8), 2);
        assert_eq!(at_once(&of(&[MB, 192 * MB, MB]), 8), 0); // xz -9
        assert_eq!(at_once(&of(&[u64::MAX, 1]), 8), 0);
        assert_eq!(at_once(&of(&[MB]), 8), 1);
        assert_eq!(at_once(&of(&[]), 8), 0);
        let file = section(b"");
        assert!(Parallel::new(&file, of(&[1; 1000]), 8).is_none());
        assert!(Parallel::new(&file, of(&[]), 8).is_none());
    }

    #[test]
    fn damage_is_found_wherever_it_is() {
        let packed = pack(&data(2 << 20), 256 << 10, CheckType::Crc64);
        let whole = unpack(&packed).unwrap();
        // In the headers, the data, the list and the footer.
        let ends = (0..40).chain(packed.len() - 60..packed.len());
        for at in ends.chain((0..packed.len()).step_by(packed.len() / 50)) {
            let mut broken = packed.clone();
            broken[at] ^= 0x10;
            match unpack(&broken) {
                Err(e) => assert!(is_damaged(&from_decoder(e)), "{at}"),
                Ok(all) => assert!(all == whole, "{at}"),
            }
        }
        for len in [0, 5, 12, 1000, packed.len() - 13, packed.len() - 1] {
            assert!(unpack(&packed[..len]).is_err() || len == 0, "{len}");
        }
        // Nothing but zeros is no xz file, and no reason to look at all of them.
        assert!(blocks(&section(&vec![0; 8 << 20])).is_none());
    }

    /// Changes the packed sizes and the sizes of blocks.
    type Lie = dyn Fn(&mut Vec<(u64, u64)>);

    #[test]
    fn a_list_that_lies() {
        let data = data(1 << 20);
        let packed = pack(&data, 256 << 10, CheckType::Crc64);
        let list = blocks(&section(&packed)).unwrap();
        let content = &packed[..list.last().unwrap().at.end as usize];
        let with = |change: &Lie| {
            let mut sizes: Vec<_> = list.iter().map(|b| (b.packed, b.size)).collect();
            change(&mut sizes);
            let mut end = vec![0];
            write_number(sizes.len() as u64, &mut end);
            for (packed, size) in sizes {
                write_number(packed, &mut end);
                write_number(size, &mut end);
            }
            end.resize(end.len().next_multiple_of(4), 0);
            end.extend(crc32fast::hash(&end).to_le_bytes());
            let mut fields = (end.len() as u32 / 4 - 1).to_le_bytes().to_vec();
            fields.extend(&packed[6..8]);
            end.extend(crc32fast::hash(&fields).to_le_bytes());
            end.extend(fields);
            end.extend(b"YZ");
            [content, &end].concat()
        };
        assert_eq!(with(&|_| {}), packed);
        // Whether it is noticed. Lists that make no sense lead to the slow way, which gets the data right without them.
        let lies: [(bool, &Lie); 7] = [
            (true, &|sizes| sizes[1].1 -= 1),
            (true, &|sizes| sizes[1].1 += 1),
            (true, &|sizes| sizes[2].1 = 0),
            (true, &|sizes| {
                sizes[0].0 += 4;
                sizes[1].0 -= 4;
            }),
            (false, &|sizes| sizes[0].1 = u64::MAX >> 1),
            (false, &|sizes| sizes[0].0 = u64::MAX >> 1),
            (true, &|sizes| sizes.push((8, 1 << 20))), // it counts them
        ];
        for (i, (is_noticed, lie)) in lies.into_iter().enumerate() {
            match unpack(&with(lie)) {
                Err(e) => assert!(is_noticed && is_damaged(&from_decoder(e)), "{i}"),
                Ok(all) => assert!(!is_noticed && all == data, "{i}"),
            }
        }
    }

    #[test]
    fn who_stops_reading_waits_for_nothing() {
        let packed = pack(&data(8 << 20), 1 << 20, CheckType::Crc64);
        let source: Arc<dyn crate::source::Source> = Arc::new(packed);
        let mut reader = decoder(Section::all(source.clone()), 4);
        reader.read_exact(&mut [0; 10]).unwrap();
        drop(reader);
        assert_eq!(Arc::strong_count(&source), 1, "a thread still has the file");
    }
}
