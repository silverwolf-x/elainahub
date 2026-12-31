//! Zstandard 解码（RFC 8878）：来一段解一段，不支持字典。
//! 时间 O(压缩前后的字节)，空间 O(窗口)，窗口上限见 `WINDOW_MAX`。
//! 自己写是因为官方的 C 库要编 11 秒，纯 Rust 的 ruzstd 0.9 在一帧收完前扣住最后一个窗口的内容不交，流式回复会卡住。
use std::io::{self, BufRead};

use bytes::Bytes;

use crate::forward::encoding::{Input, OUTPUT};

/// `Content-Encoding: zstd` 的窗口上限。https://www.rfc-editor.org/rfc/rfc9659
const WINDOW_MAX: u64 = 8 << 20;
const BLOCK_MAX: usize = 128 * 1024;

fn bad(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

fn little(bytes: &[u8]) -> u64 {
    bytes.iter().rev().fold(0, |all, byte| all << 8 | u64::from(*byte))
}

/// 等着收的是哪一节。
#[derive(Clone, Copy, Default)]
enum Step {
    #[default]
    Magic,
    Descriptor,
    /// 描述字节之后的帧头。
    Header(u8),
    SkipSize,
    Skip(usize),
    BlockHeader,
    /// 不压缩的块，还差多少字节。
    Raw(usize),
    /// 一个字节重复多少次。
    Repeat(usize),
    Packed(usize),
    Checksum,
}

/// 从 `at` 字节起的 8 字节，不够补 0。
fn load(data: &[u8], at: usize) -> u64 {
    match data.get(at..).and_then(|rest| rest.first_chunk()) {
        Some(whole) => u64::from_le_bytes(*whole),
        None => little(data.get(at..).unwrap_or_default()),
    }
}

/// 倒着读的位流。
struct Bits<'a> {
    data: &'a [u8],
    left: usize,
}

impl<'a> Bits<'a> {
    /// 最后一个字节最高的 1 是结束标记。
    fn new(data: &'a [u8]) -> io::Result<Self> {
        match data.last() {
            Some(last) if *last != 0 => Ok(Self { data, left: data.len() * 8 - last.leading_zeros() as usize - 1 }),
            _ => Err(bad("zstd bit stream has no end mark")),
        }
    }

    /// `count` 不超过 56。不够时低位补 0。
    fn peek(&self, count: usize) -> usize {
        let mask = |count: usize| (1u64 << count) - 1;
        let bits = match self.left.checked_sub(count) {
            Some(from) => load(self.data, from / 8) >> (from % 8) & mask(count),
            None => (load(self.data, 0) & mask(self.left)) << (count - self.left),
        };
        bits as usize
    }

    fn skip(&mut self, count: usize) -> io::Result<()> {
        self.left = self.left.checked_sub(count).ok_or_else(|| bad("zstd bit stream is too short"))?;
        Ok(())
    }

    fn read(&mut self, count: usize) -> io::Result<usize> {
        let bits = self.peek(count);
        self.skip(count)?;
        Ok(bits)
    }
}

#[derive(Clone, Copy, Default)]
struct Cell {
    symbol: u8,
    bits: u8,
    base: u16,
}

/// FSE 解码表。
struct Fse {
    log: usize,
    cells: Vec<Cell>,
}

impl Fse {
    fn repeat(symbol: u8) -> Self {
        Self { log: 0, cells: vec![Cell { symbol, ..Cell::default() }] }
    }

    /// `counts` 是每个符号占几格，-1 是占一格的低概率符号。加起来正好 2^log。
    fn new(log: usize, counts: &[i16]) -> io::Result<Self> {
        let size = 1usize << log;
        let mut cells = vec![Cell::default(); size];
        let mut next = [0u16; 256];
        let mut high = size;
        for (symbol, count) in counts.iter().enumerate() {
            next[symbol] = count.unsigned_abs();
            if *count == -1 {
                high -= 1;
                cells[high].symbol = symbol as u8;
            }
        }
        let mut at = 0;
        for (symbol, count) in counts.iter().enumerate() {
            for _ in 0..*count {
                cells[at].symbol = symbol as u8;
                loop {
                    at = (at + size / 2 + size / 8 + 3) % size;
                    if at < high {
                        break;
                    }
                }
            }
        }
        if at != 0 {
            return Err(bad("zstd FSE table is invalid"));
        }
        for cell in &mut cells {
            let state = &mut next[usize::from(cell.symbol)];
            let bits = log - state.ilog2() as usize;
            cell.bits = bits as u8;
            cell.base = ((usize::from(*state) << bits) - size) as u16;
            *state += 1;
        }
        Ok(Self { log, cells })
    }

    /// 读出写在 `data` 开头的表，还有它占几个字节。
    fn read(data: &[u8], max_log: usize, max_symbol: usize) -> io::Result<(Self, usize)> {
        let mut at = 0;
        let mut take = |count: usize| {
            let bits = load(data, at / 8) >> (at % 8) & ((1 << count) - 1);
            at += count;
            bits as usize
        };
        let log = take(4) + 5;
        if log > max_log {
            return Err(bad("zstd FSE table is too large"));
        }
        let mut counts = Vec::with_capacity(max_symbol + 1);
        let mut left = 1usize << log;
        while left > 0 {
            if counts.len() > max_symbol {
                return Err(bad("zstd FSE table has too many symbols"));
            }
            // 值的范围是 0 到 left + 1，小的那些少用一位。
            let bits = (left + 1).ilog2() as usize;
            let short = (2 << bits) - 1 - (left + 1);
            let mut value = take(bits);
            if value >= short {
                value += take(1) << bits;
                if value >= 1 << bits {
                    value -= short;
                }
            }
            let count = value as i16 - 1;
            left = left.checked_sub(usize::from(count.unsigned_abs())).ok_or_else(|| bad("zstd FSE table is invalid"))?;
            counts.push(count);
            while count == 0 {
                let zeros = take(2);
                counts.resize(counts.len() + zeros, 0);
                if zeros < 3 || counts.len() > max_symbol {
                    break;
                }
            }
        }
        let used = at.div_ceil(8);
        if counts.len() > max_symbol + 1 || used > data.len() {
            return Err(bad("zstd FSE table is invalid"));
        }
        Ok((Self::new(log, &counts)?, used))
    }

    fn start(&self, bits: &mut Bits) -> io::Result<usize> {
        bits.read(self.log)
    }

    fn next(&self, state: usize, bits: &mut Bits) -> io::Result<usize> {
        let cell = self.cells[state];
        Ok(usize::from(cell.base) + bits.read(usize::from(cell.bits))?)
    }
}

/// 字面量的哈夫曼表：按接下来的 `log` 位查出符号和它的位数。
struct Huffman {
    log: usize,
    cells: Vec<(u8, u8)>,
}

impl Huffman {
    /// 读出写在 `data` 开头的表，还有它占几个字节。
    fn read(data: &[u8]) -> io::Result<(Self, usize)> {
        let short = || bad("zstd Huffman table is cut off");
        let head = usize::from(*data.first().ok_or_else(short)?);
        let mut weights = Vec::with_capacity(256);
        let used = if head < 128 {
            let data = data.get(1..=head).ok_or_else(short)?;
            let (table, used) = Fse::read(data, 6, 12)?;
            let mut bits = Bits::new(&data[used..])?;
            // 两个状态轮流出符号，位读完时另一个状态还有最后一个。
            let mut states = [table.start(&mut bits)?, table.start(&mut bits)?];
            for turn in (0..2).cycle() {
                let cell = table.cells[states[turn]];
                weights.push(cell.symbol);
                if weights.len() > 254 {
                    return Err(bad("zstd Huffman table has too many symbols"));
                }
                if usize::from(cell.bits) > bits.left {
                    weights.push(table.cells[states[1 - turn]].symbol);
                    break;
                }
                states[turn] = table.next(states[turn], &mut bits)?;
            }
            head
        } else {
            let count = head - 127;
            let data = data.get(1..=count.div_ceil(2)).ok_or_else(short)?;
            weights.extend(data.iter().flat_map(|byte| [byte >> 4, byte & 15]).take(count));
            count.div_ceil(2)
        };
        // 最后一个符号的权重不写出来，由“加起来是 2 的幂”算出。
        let total: usize = weights.iter().map(|weight| (1usize << *weight) / 2).sum();
        let log = total.checked_ilog2().ok_or_else(|| bad("zstd Huffman table is empty"))? as usize + 1;
        let rest = (1 << log) - total;
        if log > 12 || !rest.is_power_of_two() {
            return Err(bad("zstd Huffman table is invalid"));
        }
        weights.push(rest.ilog2() as u8 + 1);
        let mut cells = Vec::with_capacity(1 << log);
        for weight in 1..=log {
            for (symbol, _) in weights.iter().enumerate().filter(|(_, own)| usize::from(**own) == weight) {
                cells.resize(cells.len() + (1 << (weight - 1)), (symbol as u8, (log + 1 - weight) as u8));
            }
        }
        Ok((Self { log, cells }, used + 1))
    }

    fn decode(&self, data: &[u8], count: usize, into: &mut Vec<u8>) -> io::Result<()> {
        let mut bits = Bits::new(data)?;
        for _ in 0..count {
            let (symbol, used) = self.cells[bits.peek(self.log)];
            bits.skip(usize::from(used))?;
            into.push(symbol);
        }
        if bits.left == 0 { Ok(()) } else { Err(bad("zstd literals do not fill their stream")) }
    }
}

/// 一种序列码：预设的表、表的上限，每个码的起点和附加位数。
struct Code {
    log: usize,
    counts: &'static [i16],
    max_log: usize,
    values: &'static [(u32, u8)],
}

const LITERAL: Code = Code {
    log: 6,
    counts: &[
        4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1, 1, 1, 1, -1, -1, -1, -1,
    ],
    max_log: 9,
    values: &[
        (0, 0), (1, 0), (2, 0), (3, 0), (4, 0), (5, 0), (6, 0), (7, 0), (8, 0), (9, 0), (10, 0), (11, 0), (12, 0),
        (13, 0), (14, 0), (15, 0), (16, 1), (18, 1), (20, 1), (22, 1), (24, 2), (28, 2), (32, 3), (40, 3), (48, 4),
        (64, 6), (128, 7), (256, 8), (512, 9), (1024, 10), (2048, 11), (4096, 12), (8192, 13), (16384, 14),
        (32768, 15), (65536, 16),
    ],
};

const MATCH: Code = Code {
    log: 6,
    counts: &[
        1, 4, 3, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
        1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1, -1, -1,
    ],
    max_log: 9,
    values: &[
        (3, 0), (4, 0), (5, 0), (6, 0), (7, 0), (8, 0), (9, 0), (10, 0), (11, 0), (12, 0), (13, 0), (14, 0), (15, 0),
        (16, 0), (17, 0), (18, 0), (19, 0), (20, 0), (21, 0), (22, 0), (23, 0), (24, 0), (25, 0), (26, 0), (27, 0),
        (28, 0), (29, 0), (30, 0), (31, 0), (32, 0), (33, 0), (34, 0), (35, 1), (37, 1), (39, 1), (41, 1), (43, 2),
        (47, 2), (51, 3), (59, 3), (67, 4), (83, 4), (99, 5), (131, 7), (259, 8), (515, 9), (1027, 10), (2051, 11),
        (4099, 12), (8195, 13), (16387, 14), (32771, 15), (65539, 16),
    ],
};

/// 距离码本身就是附加位数，起点是 2 的幂。
const OFFSET: Code = Code {
    log: 5,
    counts: &[1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1],
    max_log: 8,
    values: &[(0, 0); 32],
};

impl Code {
    /// 按 `mode` 换上这一块用的表。3 是沿用上一块的。
    fn table<'a>(&self, mode: u8, data: &mut &[u8], kept: &'a mut Option<Fse>) -> io::Result<&'a Fse> {
        let max_symbol = self.values.len() - 1;
        match mode & 3 {
            0 => *kept = Some(Fse::new(self.log, self.counts)?),
            1 => {
                let (symbol, rest) = data.split_first().ok_or_else(|| bad("zstd sequences are cut off"))?;
                if usize::from(*symbol) > max_symbol {
                    return Err(bad("zstd sequence code is invalid"));
                }
                *kept = Some(Fse::repeat(*symbol));
                *data = rest;
            }
            2 => {
                let (table, used) = Fse::read(data, self.max_log, max_symbol)?;
                *kept = Some(table);
                *data = &data[used..];
            }
            _ => {}
        }
        kept.as_ref().ok_or_else(|| bad("zstd block repeats a table that was never sent"))
    }

    fn value(&self, code: u8, bits: &mut Bits) -> io::Result<usize> {
        let (base, extra) = self.values[usize::from(code)];
        Ok(base as usize + bits.read(usize::from(extra))?)
    }
}

/// 一帧里跨块留着的东西。
#[derive(Default)]
struct Frame {
    /// 解出来的内容，开头不要的会丢掉，至少留一个窗口。
    history: Vec<u8>,
    literals: Vec<u8>,
    huffman: Option<Huffman>,
    tables: [Option<Fse>; 3],
    offsets: [usize; 3],
    window: usize,
    block_max: usize,
    /// 帧头写明的长度，和已经解出的长度。
    size: Option<u64>,
    made: u64,
    hash: Option<Hash>,
}

impl Frame {
    /// `data` 是描述字节之后的帧头，长度已经按它算好。
    fn new(descriptor: u8, mut data: &[u8]) -> io::Result<Self> {
        let mut take = |count: usize| {
            let (field, rest) = data.split_at(count);
            data = rest;
            little(field)
        };
        let single = descriptor & 32 != 0;
        let mut window = 0;
        if !single {
            let byte = take(1);
            let base = 1u64 << (10 + (byte >> 3));
            window = base + base / 8 * (byte & 7);
        }
        if take(DICTIONARY[usize::from(descriptor & 3)]) != 0 {
            return Err(bad("zstd frame needs a dictionary"));
        }
        let size = match (descriptor >> 6, single) {
            (0, false) => None,
            (0, true) => Some(take(1)),
            (1, _) => Some(take(2) + 256),
            (2, _) => Some(take(4)),
            _ => Some(take(8)),
        };
        if single {
            window = size.unwrap_or(0);
        }
        // 内容一次就能交完的，用不到窗口。
        if window > WINDOW_MAX && size.is_none_or(|size| size > OUTPUT as u64) {
            return Err(bad("zstd frame needs a window over 8 MiB"));
        }
        Ok(Self {
            history: Vec::new(),
            literals: Vec::new(),
            huffman: None,
            tables: [None, None, None],
            offsets: [1, 4, 8],
            window: window.min(size.unwrap_or(window)) as usize,
            block_max: window.min(BLOCK_MAX as u64) as usize,
            size,
            made: 0,
            hash: (descriptor & 4 != 0).then(Hash::new),
        })
    }

    /// 之前的内容都交出去了，只留后面还用得到的。攒够半个窗口才挪一次。
    fn trim(&mut self) {
        if self.history.len() > self.window + self.window / 2 + BLOCK_MAX {
            self.history.drain(..self.history.len() - self.window);
        }
    }

    /// 从 `start` 起是新解出来的。
    fn grown(&mut self, start: usize) -> io::Result<()> {
        let fresh = &self.history[start..];
        self.made += fresh.len() as u64;
        if self.size.is_some_and(|size| self.made > size) {
            return Err(bad("zstd frame is longer than it says"));
        }
        if let Some(hash) = &mut self.hash {
            hash.update(fresh);
        }
        Ok(())
    }

    fn block(&mut self, data: &[u8]) -> io::Result<()> {
        let mut data = self.read_literals(data)?;
        let short = || bad("zstd sequences are cut off");
        let mut take = |count: usize| {
            let (field, rest) = data.split_at_checked(count).ok_or_else(short)?;
            data = rest;
            Ok::<_, io::Error>(little(field) as usize)
        };
        let count = match take(1)? {
            255 => take(2)? + 0x7f00,
            high @ 128.. => (high - 128) * 256 + take(1)?,
            low => low,
        };
        let limit = self.history.len() + self.block_max;
        let mut literals = self.literals.as_slice();
        if count > 0 {
            let modes = take(1)? as u8;
            if modes & 3 != 0 {
                return Err(bad("zstd sequence modes are invalid"));
            }
            let [literal, offset, length] = &mut self.tables;
            let literal = LITERAL.table(modes >> 6, &mut data, literal)?;
            let offset = OFFSET.table(modes >> 4, &mut data, offset)?;
            let length = MATCH.table(modes >> 2, &mut data, length)?;
            let mut bits = Bits::new(data)?;
            let mut states = [literal.start(&mut bits)?, offset.start(&mut bits)?, length.start(&mut bits)?];
            for left in (0..count).rev() {
                let power = usize::from(offset.cells[states[1]].symbol);
                let distance = (1 << power) + bits.read(power)?;
                let copied = MATCH.value(length.cells[states[2]].symbol, &mut bits)?;
                let plain = LITERAL.value(literal.cells[states[0]].symbol, &mut bits)?;
                if left > 0 {
                    states[0] = literal.next(states[0], &mut bits)?;
                    states[2] = length.next(states[2], &mut bits)?;
                    states[1] = offset.next(states[1], &mut bits)?;
                }
                let distance = recent(&mut self.offsets, distance, plain == 0);
                let (head, rest) = literals.split_at_checked(plain).ok_or_else(|| bad("zstd block runs out of literals"))?;
                literals = rest;
                if self.history.len() + plain + copied > limit {
                    return Err(bad("zstd block is too large"));
                }
                self.history.extend_from_slice(head);
                let from = self.history.len().checked_sub(distance).filter(|_| distance != 0);
                let from = from.ok_or_else(|| bad("zstd match starts before the data"))?;
                // 距离比长度短时内容会重叠，每次能抄的翻倍。
                let end = self.history.len() + copied;
                while self.history.len() < end {
                    let count = (end - self.history.len()).min(self.history.len() - from);
                    self.history.extend_from_within(from..from + count);
                }
            }
            if bits.left != 0 {
                return Err(bad("zstd sequences do not fill their stream"));
            }
        } else if !data.is_empty() {
            return Err(bad("zstd block has data after its end"));
        }
        if self.history.len() + literals.len() > limit {
            return Err(bad("zstd block is too large"));
        }
        self.history.extend_from_slice(literals);
        Ok(())
    }

    /// 字面量解进 `literals`，返回块里剩下的部分。
    fn read_literals<'a>(&mut self, data: &'a [u8]) -> io::Result<&'a [u8]> {
        let short = || bad("zstd literals are cut off");
        let first = *data.first().ok_or_else(short)?;
        let (kind, format) = (first & 3, first >> 2 & 3);
        let packed = kind >= 2;
        // 头占几个字节，长度占几位。
        let (head, width) = match (packed, format) {
            (false, 0 | 2) => (1, 5),
            (false, 1) => (2, 12),
            (false, _) => (3, 20),
            (true, 0 | 1) => (3, 10),
            (true, 2) => (4, 14),
            (true, _) => (5, 18),
        };
        let (field, data) = data.split_at_checked(head).ok_or_else(short)?;
        let sizes = little(field) >> if width == 5 { 3 } else { 4 };
        let size = (sizes & ((1 << width) - 1)) as usize;
        if size > self.block_max {
            return Err(bad("zstd literals are too large"));
        }
        self.literals.clear();
        let used = match kind {
            0 => size,
            1 => 1,
            _ => (sizes >> width) as usize,
        };
        let (mut body, data) = data.split_at_checked(used).ok_or_else(short)?;
        match kind {
            0 => self.literals.extend_from_slice(body),
            1 => self.literals.resize(size, body[0]),
            _ => {
                if kind == 2 {
                    let (table, used) = Huffman::read(body)?;
                    self.huffman = Some(table);
                    body = &body[used..];
                }
                let table = self.huffman.as_ref().ok_or_else(|| bad("zstd block repeats a table that was never sent"))?;
                if format == 0 {
                    table.decode(body, size, &mut self.literals)?;
                } else {
                    // 分成四段，前三段一样长，开头写着前三段压缩后的长度。
                    let (jumps, mut body) = body.split_at_checked(6).ok_or_else(short)?;
                    let part = size.div_ceil(4);
                    let last = size.checked_sub(part * 3).ok_or_else(|| bad("zstd literals are too short to split"))?;
                    for jump in jumps.chunks_exact(2) {
                        let (stream, rest) = body.split_at_checked(little(jump) as usize).ok_or_else(short)?;
                        table.decode(stream, part, &mut self.literals)?;
                        body = rest;
                    }
                    table.decode(body, last, &mut self.literals)?;
                }
            }
        }
        Ok(data)
    }
}

/// 把写着的距离换成真的距离，并记下最近用过的三个。1 到 3 是最近用过的，前面没有字面量时往后错一个。
fn recent(offsets: &mut [usize; 3], value: usize, shifted: bool) -> usize {
    let [first, second, third] = *offsets;
    let which = if value > 3 { 4 } else { value - 1 + usize::from(shifted) };
    let (distance, others) = match which {
        0 => return first,
        1 => (second, [first, third]),
        2 => (third, [first, second]),
        // 减成 0 的由调用方报错。
        3 => (first - 1, [first, second]),
        _ => (value - 3, [first, second]),
    };
    *offsets = [distance, others[0], others[1]];
    distance
}

/// 字典编号占几个字节。
const DICTIONARY: [usize; 4] = [0, 1, 2, 4];

#[derive(Default)]
pub(super) struct Decoder {
    pub input: Input,
    step: Step,
    /// 没收齐的一节。
    held: Vec<u8>,
    /// 这一块是帧里最后一块。
    last: bool,
    frame: Frame,
    /// `frame.history` 里交出去了多少。
    sent: usize,
}

impl Decoder {
    pub fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        loop {
            let ready = &self.frame.history[self.sent..];
            if !ready.is_empty() {
                let len = ready.len().min(into.len());
                into[..len].copy_from_slice(&ready[..len]);
                self.sent += len;
                return Ok(len);
            }
            match self.step {
                Step::Raw(0) => {
                    self.end_block()?;
                    continue;
                }
                Step::Skip(0) => {
                    self.step = Step::Magic;
                    continue;
                }
                _ => {}
            }
            let have = self.input.fill_buf()?.len();
            if have == 0 {
                let whole = matches!(self.step, Step::Magic) && self.held.is_empty();
                return if whole { Ok(0) } else { Err(io::ErrorKind::UnexpectedEof.into()) };
            }
            let want = match self.step {
                Step::Descriptor | Step::Repeat(_) => 1,
                Step::BlockHeader => 3,
                Step::Magic | Step::SkipSize | Step::Checksum => 4,
                Step::Header(descriptor) => {
                    let single = usize::from(descriptor >> 5 & 1);
                    let size = [single, 2, 4, 8][usize::from(descriptor >> 6)];
                    1 - single + DICTIONARY[usize::from(descriptor & 3)] + size
                }
                Step::Packed(size) => size,
                // 这两种不用等收齐。
                Step::Raw(left) | Step::Skip(left) => left.min(have),
            };
            let piece = if self.held.is_empty() && have >= want {
                self.input.chunk.split_to(want)
            } else {
                let more = have.min(want - self.held.len());
                self.held.extend_from_slice(&self.input.chunk.split_to(more));
                if self.held.len() < want {
                    continue;
                }
                Bytes::from(std::mem::take(&mut self.held))
            };
            self.advance(&piece)?;
        }
    }

    /// 一节收齐了。
    fn advance(&mut self, piece: &[u8]) -> io::Result<()> {
        let start = self.frame.history.len();
        match self.step {
            Step::Magic => {
                self.step = match little(piece) {
                    0xfd2f_b528 => Step::Descriptor,
                    0x184d_2a50..=0x184d_2a5f => Step::SkipSize,
                    _ => return Err(bad("not a zstd frame")),
                };
            }
            Step::Descriptor => {
                if piece[0] & 8 != 0 {
                    return Err(bad("zstd frame header is invalid"));
                }
                self.step = Step::Header(piece[0]);
            }
            Step::Header(descriptor) => {
                self.frame = Frame::new(descriptor, piece)?;
                self.sent = 0;
                self.step = Step::BlockHeader;
            }
            Step::SkipSize => self.step = Step::Skip(little(piece) as usize),
            Step::Skip(left) => self.step = Step::Skip(left - piece.len()),
            Step::BlockHeader => {
                self.frame.trim();
                self.sent = self.frame.history.len();
                let header = little(piece) as usize;
                let size = header >> 3;
                if size > self.frame.block_max {
                    return Err(bad("zstd block is too large"));
                }
                self.last = header & 1 != 0;
                self.step = match header >> 1 & 3 {
                    0 => Step::Raw(size),
                    1 => Step::Repeat(size),
                    2 if size >= 2 => Step::Packed(size),
                    _ => return Err(bad("zstd block header is invalid")),
                };
            }
            Step::Raw(left) => {
                self.frame.history.extend_from_slice(piece);
                self.frame.grown(start)?;
                self.step = Step::Raw(left - piece.len());
            }
            Step::Repeat(size) => {
                self.frame.history.resize(start + size, piece[0]);
                self.frame.grown(start)?;
                self.end_block()?;
            }
            Step::Packed(_) => {
                self.frame.block(piece)?;
                self.frame.grown(start)?;
                self.end_block()?;
            }
            Step::Checksum => {
                if self.frame.hash.as_ref().is_some_and(|hash| hash.finish() & 0xffff_ffff != little(piece)) {
                    return Err(bad("zstd checksum does not match"));
                }
                self.step = Step::Magic;
            }
        }
        Ok(())
    }

    fn end_block(&mut self) -> io::Result<()> {
        self.step = if !self.last {
            Step::BlockHeader
        } else if self.frame.size.is_some_and(|size| size != self.frame.made) {
            return Err(bad("zstd frame is shorter than it says"));
        } else if self.frame.hash.is_some() {
            Step::Checksum
        } else {
            Step::Magic
        };
        Ok(())
    }
}

const PRIMES: [u64; 5] = [
    0x9e37_79b1_85eb_ca87,
    0xc2b2_ae3d_27d4_eb4f,
    0x1656_67b1_9e37_79f9,
    0x85eb_ca77_c2b2_ae63,
    0x27d4_eb2f_1656_67c5,
];

/// XXH64。
struct Hash {
    lanes: [u64; 4],
    /// 不满 32 字节的尾巴。
    tail: Vec<u8>,
    total: u64,
    seed: u64,
}

impl Hash {
    /// 种子为 0 的。zstd 帧校验和用它。
    fn new() -> Self {
        Self::with_seed(0)
    }

    fn with_seed(seed: u64) -> Self {
        let lanes = [
            seed.wrapping_add(PRIMES[0]).wrapping_add(PRIMES[1]),
            seed.wrapping_add(PRIMES[1]),
            seed,
            seed.wrapping_sub(PRIMES[0]),
        ];
        Self { lanes, tail: Vec::with_capacity(32), total: 0, seed }
    }

    fn round(lane: u64, word: u64) -> u64 {
        lane.wrapping_add(word.wrapping_mul(PRIMES[1])).rotate_left(31).wrapping_mul(PRIMES[0])
    }

    fn mix(lanes: &mut [u64; 4], stripe: &[u8]) {
        for (lane, word) in lanes.iter_mut().zip(stripe.chunks_exact(8)) {
            *lane = Self::round(*lane, load(word, 0));
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total += data.len() as u64;
        if !self.tail.is_empty() {
            let (head, rest) = data.split_at(data.len().min(32 - self.tail.len()));
            self.tail.extend_from_slice(head);
            data = rest;
            if self.tail.len() < 32 {
                return;
            }
            Self::mix(&mut self.lanes, &self.tail);
            self.tail.clear();
        }
        let stripes = data.chunks_exact(32);
        self.tail.extend_from_slice(stripes.remainder());
        stripes.for_each(|stripe| Self::mix(&mut self.lanes, stripe));
    }

    fn finish(&self) -> u64 {
        let [a, b, c, d] = self.lanes;
        let mut hash = if self.total < 32 {
            self.seed.wrapping_add(PRIMES[4])
        } else {
            let sum = a.rotate_left(1).wrapping_add(b.rotate_left(7)).wrapping_add(c.rotate_left(12));
            self.lanes.iter().fold(sum.wrapping_add(d.rotate_left(18)), |hash, lane| {
                (hash ^ Self::round(0, *lane)).wrapping_mul(PRIMES[0]).wrapping_add(PRIMES[3])
            })
        };
        hash = hash.wrapping_add(self.total);
        let words = self.tail.chunks_exact(8);
        let mut rest = words.remainder();
        for word in words {
            hash = (hash ^ Self::round(0, load(word, 0))).rotate_left(27).wrapping_mul(PRIMES[0]).wrapping_add(PRIMES[3]);
        }
        if let Some((half, after)) = rest.split_at_checked(4) {
            hash = (hash ^ little(half).wrapping_mul(PRIMES[0])).rotate_left(23).wrapping_mul(PRIMES[1]).wrapping_add(PRIMES[2]);
            rest = after;
        }
        for byte in rest {
            hash = (hash ^ u64::from(*byte).wrapping_mul(PRIMES[4])).rotate_left(11).wrapping_mul(PRIMES[0]);
        }
        hash = (hash ^ hash >> 33).wrapping_mul(PRIMES[1]);
        hash = (hash ^ hash >> 29).wrapping_mul(PRIMES[2]);
        hash ^ hash >> 32
    }
}

/// 带种子的 XXH64。计费行的 cch 用固定种子。时间 O(数据长度)，空间 O(1)。
pub(crate) fn xxh64(data: &[u8], seed: u64) -> u64 {
    xxh64_parts([data], seed)
}

/// 分段给的数据按接起来的算。
pub(crate) fn xxh64_parts<'a>(parts: impl IntoIterator<Item = &'a [u8]>, seed: u64) -> u64 {
    let mut hash = Hash::with_seed(seed);
    parts.into_iter().for_each(|part| hash.update(part));
    hash.finish()
}
