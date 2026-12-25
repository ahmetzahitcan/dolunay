use std::{collections::BTreeMap, rc::Rc};

use crate::{geometry::{SCRATCHPAD_BASE, SCRATCHPAD_SIZE}, illegal::Illegal, main_memory::WordBytes};

const ROM_ADDRESS: u32 = 0x0000_0000;
pub const ROM_SIZE: usize = 4096; // 4 KiB

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Region {
    Rom,
    Scratchpad,
    Unmapped,
}

impl Region {
    pub fn of(address: u32) -> Self {
        if (ROM_ADDRESS..ROM_ADDRESS + ROM_SIZE as u32).contains(&address) {
            Self::Rom
        } else if (SCRATCHPAD_BASE..SCRATCHPAD_BASE + SCRATCHPAD_SIZE as u32).contains(&address) {
            Self::Scratchpad
        } else {
            Self::Unmapped
        }
    }
}

/// A store of 1, 2 or 4 bytes. It holds only the bytes it writes, so the
/// stores of one instruction commit in any order once none overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Store {
    region: Region,
    /// The first byte written.
    address: u32,
    size: u32,
    /// The bytes written, the first `size` of these. One of them is `None` only
    /// in a word of a `dma.get`, which copies a byte without a value as one.
    bytes: WordBytes,
}

/// One access to memory in one instruction: the bytes it reads or writes, and
/// the threads that make it. A load or store is one access per thread; an
/// atomic access is one for the whole active path (spec/ATOMICS.md §1), and so
/// is a transfer's, to its block in the scratchpad (spec/MEMORY.md §3.2). A
/// fetch is not an access: it reads only code, which nothing writes
/// (spec/RACES.md §2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    /// The threads making the access, in increasing order of ID.
    pub thread_ids: Vec<usize>,
    /// The first byte accessed.
    pub address: u32,
    /// How many bytes, from `address` on.
    pub size: u32,
    pub kind: AccessKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessKind {
    Load,
    Store,
    /// Reads a word and writes it back (spec/ATOMICS.md §1). Two of them that
    /// apply the same operation and both discard the old value do not
    /// conflict (spec/RACES.md §2).
    Atomic { op: AtomicOp, discards_old: bool },
}

/// The operations of an atomic access (spec/ATOMICS.md §1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtomicOp {
    Add,
    And,
    Or,
    Xor,
    Min,
    Max,
    Minu,
    Maxu,
}

impl AtomicOp {
    /// `value` combined with one more operand. Every operation is
    /// independent of the order of its operands, so folding a path's
    /// operands in any order gives the same word (spec/ATOMICS.md §1.1).
    pub fn apply(self, value: u32, operand: u32) -> u32 {
        match self {
            AtomicOp::Add => value.wrapping_add(operand),
            AtomicOp::And => value & operand,
            AtomicOp::Or => value | operand,
            AtomicOp::Xor => value ^ operand,
            AtomicOp::Min => (value as i32).min(operand as i32) as u32,
            AtomicOp::Max => (value as i32).max(operand as i32) as u32,
            AtomicOp::Minu => value.min(operand),
            AtomicOp::Maxu => value.max(operand),
        }
    }
}

/// A barrier: a pair of words that holds one (spec/BARRIERS.md §1, §2).
/// Both masks are read from memory, where all of its state is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Barrier {
    /// The warp that executed the `binit`.
    pub owner: usize,
    /// *E*, at the pair's address.
    pub expected: u32,
    /// *R*, at the pair's address plus 4.
    pub arrived: u32,
}

impl Barrier {
    /// *R* is neither empty nor *E* (spec/BARRIERS.md §2).
    pub fn is_waiting(&self) -> bool {
        self.arrived != 0 && !self.is_spent()
    }

    /// *R* = *E* (spec/BARRIERS.md §2).
    pub fn is_spent(&self) -> bool {
        self.arrived == self.expected
    }
}

/// What `binit` or `bsync` writes to a pair (spec/BARRIERS.md §3, §4).
/// Unlike a [`Store`], it does not end the barrier the pair holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarrierWrite {
    /// `binit`: *E* = `expected`, *R* empty; the pair now holds a barrier of
    /// `owner`.
    Init { address: u32, owner: usize, expected: u32 },
    /// `bsync`: *R* = `arrived`.
    Arrive { address: u32, arrived: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressSpace {
    /// The program's image, which the code region holds from its base. A byte
    /// of the region past the image's end has no value (spec/MEMORY.md §2,
    /// "Initial contents").
    image: Rc<[u8]>,
    /// Each byte of the scratchpad, `None` while it has no value: loading it is
    /// then illegal (spec/MEMORY.md §2, "Initial contents"), and a transfer
    /// copies it as it is (§3.1).
    scratchpad: Box<[Option<u8>; SCRATCHPAD_SIZE]>,
    /// The pairs that hold a barrier, by address, with the warp each belongs
    /// to (spec/BARRIERS.md §2). The model keeps it only to detect illegal
    /// acts; it is not part of the observation (spec/BARRIERS.md §6.1).
    barriers: BTreeMap<u32, usize>,
}

/// The value of `bytes`, least significant first (RISC-V unprivileged ISA,
/// "Memory").
fn little_endian(bytes: impl Iterator<Item = u8>) -> u32 {
    bytes.enumerate().fold(0, |value, (i, b)| value | (b as u32) << (8 * i))
}

impl AddressSpace {
    /// The code region holds `image`, and nothing has written the scratchpad.
    ///
    /// Panics: if `image` is larger than the code region.
    pub fn new(image: Rc<[u8]>) -> AddressSpace {
        assert!(image.len() <= ROM_SIZE, "an image of {} bytes does not fit in {ROM_SIZE}", image.len());
        AddressSpace { image, scratchpad: Box::new([None; SCRATCHPAD_SIZE]), barriers: BTreeMap::new() }
    }

    /// The instruction word at `pc`. Code is fetched from the code region
    /// only; fetching from the scratchpad is illegal (spec/MEMORY.md §1), and
    /// so is fetching past the image's end (§2, "Initial contents").
    pub fn fetch(&self, pc: u32) -> Result<u32, Illegal> {
        assert!(pc.is_multiple_of(4), "Unaligned fetch reached address space!");
        match Region::of(pc) {
            Region::Rom => self.read_image(pc, 4).ok_or(Illegal::FetchPastImageEnd),
            Region::Scratchpad => Err(Illegal::FetchFromScratchpad),
            Region::Unmapped => Err(Illegal::UnmappedAddress),
        }
    }

    /// The `size` bytes at `address`, little-endian, zero-extended, as a load
    /// or an atomic access reads them. Reading a byte that has no value is
    /// illegal (spec/MEMORY.md §2, "Initial contents"), and so is reading a
    /// pair that holds a barrier (spec/BARRIERS.md §2).
    pub fn load(&self, address: u32, size: u32) -> Result<u32, Illegal> {
        if self.barriers.contains_key(&pair_of(address)) {
            return Err(Illegal::BarrierRead);
        }
        self.read(address, size)
    }

    /// The word at `address` of the scratchpad, as a `dma.put` copies it: a byte
    /// may have no value (spec/MEMORY.md §3.1), but reading a pair that holds a
    /// barrier is still illegal (spec/BARRIERS.md §2).
    pub fn copy_out(&self, address: u32) -> Result<WordBytes, Illegal> {
        if self.barriers.contains_key(&pair_of(address)) {
            return Err(Illegal::BarrierRead);
        }
        let offset = (address - SCRATCHPAD_BASE) as usize;
        Ok(std::array::from_fn(|i| self.scratchpad[offset + i]))
    }

    /// The `size` bytes at `address`, little-endian, zero-extended, whatever
    /// the barriers: what an observer outside the machine sees. Reading a byte
    /// that has no value is illegal (spec/MEMORY.md §2, "Initial contents").
    pub fn read(&self, address: u32, size: u32) -> Result<u32, Illegal> {
        debug_assert!(matches!(size, 1 | 2 | 4), "Invalid load size {size}");
        if !address.is_multiple_of(size) {
            unreachable!("Unaligned access reached address space!")
        }

        match Region::of(address) {
            Region::Rom => self.read_image(address, size).ok_or(Illegal::LoadPastImageEnd),
            Region::Scratchpad => {
                let offset = (address - SCRATCHPAD_BASE) as usize;
                let bytes: Option<Vec<u8>> = self.scratchpad[offset..offset + size as usize].iter().copied().collect();
                bytes.map(|b| little_endian(b.into_iter())).ok_or(Illegal::UnwrittenMemory)
            },
            Region::Unmapped => Err(Illegal::UnmappedAddress),
        }
    }

    /// The `size` bytes at `address` of the code region, little-endian,
    /// zero-extended, or `None` if one of them is past the image's end.
    fn read_image(&self, address: u32, size: u32) -> Option<u32> {
        let offset = (address - ROM_ADDRESS) as usize;
        let bytes = self.image.get(offset..offset + size as usize)?;
        Some(little_endian(bytes.iter().copied()))
    }

    /// A store from warp `warp_id`. A store to a pair that holds a barrier
    /// ends it, and is illegal while the barrier waits, or from another warp
    /// unless the barrier is spent (spec/BARRIERS.md §2).
    pub fn eval_store(&self, warp_id: usize, address: u32, size: u32, value: u32) -> Result<Store, Illegal> {
        let bytes = value.to_le_bytes();
        self.eval_write(warp_id, address, size, std::array::from_fn(|i| (i < size as usize).then_some(bytes[i])))
    }

    /// One word of a `dma.get` that warp `warp_id` issued: a store to it, except
    /// that a byte may have no value (spec/MEMORY.md §3.1).
    pub fn eval_copy_in(&self, warp_id: usize, address: u32, bytes: WordBytes) -> Result<Store, Illegal> {
        self.eval_write(warp_id, address, 4, bytes)
    }

    fn eval_write(&self, warp_id: usize, address: u32, size: u32, bytes: WordBytes) -> Result<Store, Illegal> {
        debug_assert!(matches!(size, 1 | 2 | 4), "Invalid store size {size}");
        if !address.is_multiple_of(size) {
            unreachable!("Unaligned access reached address space!")
        }

        let region = Region::of(address);
        match region {
            Region::Rom => return Err(Illegal::StoreToRom),
            Region::Scratchpad => {},
            Region::Unmapped => return Err(Illegal::UnmappedAddress),
        }
        if let Some(barrier) = self.barrier(pair_of(address)) {
            check_barrier_write(&barrier, warp_id)?;
        }
        Ok(Store { region, address, size, bytes })
    }

    pub fn commit_store(&mut self, store: Store) {
        debug_assert_eq!(store.region, Region::of(store.address));

        // Only the scratchpad can be written: eval_store refuses the rest.
        let Store { address, size, bytes, .. } = store;
        self.write(address, &bytes[..size as usize]);
        // Anything but `binit` and `bsync` that writes a pair ends the
        // barrier it holds (spec/BARRIERS.md §2).
        self.barriers.remove(&pair_of(address));
    }

    /// Writes `bytes` from `address` on in the scratchpad.
    fn write(&mut self, address: u32, bytes: &[Option<u8>]) {
        let offset = (address - SCRATCHPAD_BASE) as usize;
        self.scratchpad[offset..offset + bytes.len()].copy_from_slice(bytes);
    }
}

/// The address of the naturally aligned 8-byte pair holding `address`. An
/// aligned access of at most 8 bytes touches only that pair.
fn pair_of(address: u32) -> u32 {
    address & !7
}

/// Whether warp `warp_id` may write a pair that holds `barrier`
/// (spec/BARRIERS.md §2).
fn check_barrier_write(barrier: &Barrier, warp_id: usize) -> Result<(), Illegal> {
    if barrier.is_waiting() {
        Err(Illegal::WriteToWaitingBarrier)
    } else if barrier.owner != warp_id && !barrier.is_spent() {
        Err(Illegal::BarrierOfAnotherWarp)
    } else {
        Ok(())
    }
}

// Barriers (spec/BARRIERS.md)
impl AddressSpace {
    /// Whether `address` may hold a barrier: a naturally aligned pair in
    /// memory a store may write (spec/BARRIERS.md §1).
    pub fn check_pair(address: u32) -> Result<(), Illegal> {
        if !address.is_multiple_of(8) {
            return Err(Illegal::UnalignedAccess);
        }
        match Region::of(address) {
            Region::Scratchpad => Ok(()),
            Region::Rom => Err(Illegal::StoreToRom),
            Region::Unmapped => Err(Illegal::UnmappedAddress),
        }
    }

    /// The barrier the pair at `address` holds, if it holds one.
    pub fn barrier(&self, address: u32) -> Option<Barrier> {
        let &owner = self.barriers.get(&address)?;
        let word = |a| self.read(a, 4).expect("binit writes both words of a pair");
        Some(Barrier { owner, expected: word(address), arrived: word(address + 4) })
    }

    /// `binit` from warp `warp_id` with *E* = `expected` (spec/BARRIERS.md
    /// §3). Illegal while the pair holds a waiting barrier, or another warp's
    /// that is not spent (§2).
    pub fn eval_binit(&self, warp_id: usize, address: u32, expected: u32) -> Result<BarrierWrite, Illegal> {
        Self::check_pair(address)?;
        if let Some(barrier) = self.barrier(address) {
            check_barrier_write(&barrier, warp_id)?;
        }
        Ok(BarrierWrite::Init { address, owner: warp_id, expected })
    }

    pub fn commit_barrier_write(&mut self, write: BarrierWrite) {
        match write {
            BarrierWrite::Init { address, owner, expected } => {
                self.write(address, &expected.to_le_bytes().map(Some));
                self.write(address + 4, &[Some(0); 4]);
                self.barriers.insert(address, owner);
            },
            BarrierWrite::Arrive { address, arrived } => {
                debug_assert!(self.barriers.contains_key(&address), "bsync writes only a pair that holds a barrier");
                self.write(address + 4, &arrived.to_le_bytes().map(Some));
            },
        }
    }
}

/// An address space for tests, whose ROM holds `words` from address 0 and zeros
/// after them.
#[cfg(test)]
pub(crate) fn rom_of(words: &[u32]) -> AddressSpace {
    let mut rom = [0; ROM_SIZE];
    for (i, w) in words.iter().enumerate() {
        rom[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
    }
    AddressSpace::new(Rc::new(rom))
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;

    #[test]
    fn load() {
        let mut rom = [0; ROM_SIZE];
        rom[..4].copy_from_slice(&[0x01, 0x02, 0x03, 0x04]);
        let address_space = AddressSpace::new(Rc::new(rom));

        assert_eq!(address_space.load(0x0000_0000, 4), Ok(0x04030201));
        assert_eq!(address_space.load(0x0000_0001, 1), Ok(0x02));
        assert_eq!(address_space.load(0x0000_0002, 2), Ok(0x0403));
        assert_eq!(address_space.load(0x0000_1000, 4), Err(Illegal::UnmappedAddress));
        assert_eq!(address_space.load(0x0001_0000, 4), Err(Illegal::UnmappedAddress));
    }

    #[test]
    fn atomic_operations_combine_two_words() {
        // spec/ATOMICS.md §1.1: add wraps; min and max compare signed, minu
        // and maxu unsigned.
        const NEG: u32 = -2i32 as u32;
        assert_eq!(AtomicOp::Add.apply(u32::MAX, 2), 1);
        assert_eq!(AtomicOp::And.apply(0b1100, 0b1010), 0b1000);
        assert_eq!(AtomicOp::Or.apply(0b1100, 0b1010), 0b1110);
        assert_eq!(AtomicOp::Xor.apply(0b1100, 0b1010), 0b0110);
        assert_eq!(AtomicOp::Min.apply(NEG, 1), NEG);
        assert_eq!(AtomicOp::Max.apply(NEG, 1), 1);
        assert_eq!(AtomicOp::Minu.apply(NEG, 1), 1);
        assert_eq!(AtomicOp::Maxu.apply(NEG, 1), NEG);
    }

    #[test]
    fn the_scratchpad_spans_its_base_and_size() {
        let end = SCRATCHPAD_BASE + SCRATCHPAD_SIZE as u32;
        assert_eq!(Region::of(SCRATCHPAD_BASE - 1), Region::Unmapped);
        assert_eq!(Region::of(SCRATCHPAD_BASE), Region::Scratchpad);
        assert_eq!(Region::of(end - 1), Region::Scratchpad);
        assert_eq!(Region::of(end), Region::Unmapped);
    }

    fn store(address_space: &mut AddressSpace, address: u32, size: u32, value: u32) {
        let store = address_space.eval_store(0, address, size, value).unwrap();
        address_space.commit_store(store);
    }

    #[test]
    fn a_store_to_the_scratchpad_reads_back() {
        let mut address_space = AddressSpace::new(Rc::new([0; ROM_SIZE]));
        store(&mut address_space, SCRATCHPAD_BASE, 4, 0x0403_0201);
        store(&mut address_space, SCRATCHPAD_BASE + 1, 1, 0xAB);
        store(&mut address_space, SCRATCHPAD_BASE + 6, 2, 0xFFFF_CDEF);

        assert_eq!(address_space.load(SCRATCHPAD_BASE, 4), Ok(0x0403_AB01));
        assert_eq!(address_space.load(SCRATCHPAD_BASE + 2, 2), Ok(0x0403));
        assert_eq!(address_space.load(SCRATCHPAD_BASE + 6, 2), Ok(0xCDEF));
    }

    #[test]
    fn reading_an_unwritten_scratchpad_byte_is_illegal() {
        // spec/MEMORY.md §2, "Initial contents": every byte read must have
        // been written, so a word with one written byte is still illegal.
        let mut address_space = AddressSpace::new(Rc::new([0; ROM_SIZE]));
        assert_eq!(address_space.load(SCRATCHPAD_BASE, 1), Err(Illegal::UnwrittenMemory));
        store(&mut address_space, SCRATCHPAD_BASE, 1, 0x7F);
        assert_eq!(address_space.load(SCRATCHPAD_BASE, 1), Ok(0x7F));
        assert_eq!(address_space.load(SCRATCHPAD_BASE, 2), Err(Illegal::UnwrittenMemory));
        assert_eq!(address_space.load(SCRATCHPAD_BASE, 4), Err(Illegal::UnwrittenMemory));
    }

    #[test]
    fn reading_past_the_end_of_the_image_is_illegal() {
        // spec/MEMORY.md §2, "Initial contents": as in the scratchpad, every
        // byte read must have a value.
        let address_space = AddressSpace::new(Rc::new([1, 2, 3, 4, 5, 6]));
        assert_eq!(address_space.fetch(0), Ok(0x0403_0201));
        assert_eq!(address_space.load(4, 2), Ok(0x0605));
        assert_eq!(address_space.load(4, 4), Err(Illegal::LoadPastImageEnd));
        assert_eq!(address_space.load(6, 1), Err(Illegal::LoadPastImageEnd));
        assert_eq!(address_space.fetch(8), Err(Illegal::FetchPastImageEnd));
    }

    #[test]
    fn fetching_from_the_scratchpad_is_illegal() {
        // spec/MEMORY.md §1: code is fetched from the code region only, even
        // when the scratchpad word is written.
        let mut address_space = AddressSpace::new(Rc::new([0; ROM_SIZE]));
        store(&mut address_space, SCRATCHPAD_BASE, 4, 0x0000_0013);
        assert_eq!(address_space.fetch(SCRATCHPAD_BASE), Err(Illegal::FetchFromScratchpad));
        assert_eq!(address_space.fetch(0), Ok(0));
    }

    // Callers must align addresses before they reach the address space.
    #[test]
    #[should_panic(expected = "Unaligned access reached address space!")]
    fn unaligned_load_panics() {
        AddressSpace::new(Rc::new([0; ROM_SIZE])).load(0x0000_0001, 4).ok();
    }

    #[test]
    #[should_panic(expected = "Unaligned access reached address space!")]
    fn unaligned_store_panics() {
        AddressSpace::new(Rc::new([0; ROM_SIZE])).eval_store(0, SCRATCHPAD_BASE + 1, 4, 0).ok();
    }

    /// An address space whose pair at the scratchpad's base holds a barrier
    /// of warp 0 with *E* = {0, 1} and *R* = `arrived`.
    fn with_barrier(arrived: u32) -> AddressSpace {
        let mut address_space = AddressSpace::new(Rc::new([0; ROM_SIZE]));
        address_space.commit_barrier_write(BarrierWrite::Init { address: SCRATCHPAD_BASE, owner: 0, expected: 0b11 });
        if arrived != 0 {
            address_space.commit_barrier_write(BarrierWrite::Arrive { address: SCRATCHPAD_BASE, arrived });
        }
        address_space
    }

    #[test]
    fn a_pair_holds_a_barrier_from_binit_until_a_store_writes_it() {
        // spec/BARRIERS.md §2: only bsync reads the pair, and a store by its
        // warp to an idle barrier ends it.
        let mut address_space = with_barrier(0);
        assert_eq!(address_space.barrier(SCRATCHPAD_BASE), Some(Barrier { owner: 0, expected: 0b11, arrived: 0 }));
        assert_eq!(address_space.load(SCRATCHPAD_BASE, 4), Err(Illegal::BarrierRead));
        assert_eq!(address_space.load(SCRATCHPAD_BASE + 7, 1), Err(Illegal::BarrierRead));
        assert_eq!(address_space.read(SCRATCHPAD_BASE, 4), Ok(0b11));
        assert_eq!(address_space.load(SCRATCHPAD_BASE + 8, 1), Err(Illegal::UnwrittenMemory));

        store(&mut address_space, SCRATCHPAD_BASE + 6, 1, 0xAB);
        assert_eq!(address_space.barrier(SCRATCHPAD_BASE), None);
        assert_eq!(address_space.load(SCRATCHPAD_BASE + 4, 4), Ok(0x00AB_0000));
    }

    #[test]
    fn writing_a_waiting_barrier_is_illegal_for_every_warp() {
        // spec/BARRIERS.md §2, §6.3; binit included.
        let address_space = with_barrier(0b01);
        for warp_id in [0, 1] {
            assert_eq!(address_space.eval_store(warp_id, SCRATCHPAD_BASE + 4, 4, 0), Err(Illegal::WriteToWaitingBarrier));
            assert_eq!(address_space.eval_binit(warp_id, SCRATCHPAD_BASE, 1), Err(Illegal::WriteToWaitingBarrier));
        }
    }

    #[test]
    fn another_warp_may_write_a_barrier_only_once_it_is_spent() {
        // spec/BARRIERS.md §2.
        let idle = with_barrier(0);
        assert_eq!(idle.eval_store(1, SCRATCHPAD_BASE, 1, 0), Err(Illegal::BarrierOfAnotherWarp));
        assert_eq!(idle.eval_binit(1, SCRATCHPAD_BASE, 1), Err(Illegal::BarrierOfAnotherWarp));
        assert!(idle.eval_store(0, SCRATCHPAD_BASE, 1, 0).is_ok());
        assert!(idle.eval_binit(0, SCRATCHPAD_BASE, 1).is_ok());

        let mut spent = with_barrier(0b11);
        assert!(spent.eval_store(1, SCRATCHPAD_BASE, 1, 0).is_ok());
        let binit = spent.eval_binit(1, SCRATCHPAD_BASE, 0b100).unwrap();
        spent.commit_barrier_write(binit);
        assert_eq!(spent.barrier(SCRATCHPAD_BASE), Some(Barrier { owner: 1, expected: 0b100, arrived: 0 }));
    }

    #[test]
    fn a_barrier_is_an_aligned_pair_a_store_may_write() {
        // spec/BARRIERS.md §1.
        assert_eq!(AddressSpace::check_pair(SCRATCHPAD_BASE), Ok(()));
        assert_eq!(AddressSpace::check_pair(SCRATCHPAD_BASE + 4), Err(Illegal::UnalignedAccess));
        assert_eq!(AddressSpace::check_pair(ROM_ADDRESS), Err(Illegal::StoreToRom));
        assert_eq!(AddressSpace::check_pair(SCRATCHPAD_BASE - 8), Err(Illegal::UnmappedAddress));
    }
}
