use std::rc::Rc;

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
        AddressSpace { image, scratchpad: Box::new([None; SCRATCHPAD_SIZE]) }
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

    /// The word at `address` of the scratchpad, as a `dma.put` copies it: a byte
    /// may have no value (spec/MEMORY.md §3.1).
    pub fn copy_out(&self, address: u32) -> WordBytes {
        let offset = (address - SCRATCHPAD_BASE) as usize;
        std::array::from_fn(|i| self.scratchpad[offset + i])
    }

    /// The `size` bytes at `address`, little-endian, zero-extended. Reading a
    /// byte that has no value is illegal (spec/MEMORY.md §2, "Initial
    /// contents").
    pub fn load(&self, address: u32, size: u32) -> Result<u32, Illegal> {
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

    /// A store of the low `size` bytes of `value`.
    pub fn eval_store(&self, address: u32, size: u32, value: u32) -> Result<Store, Illegal> {
        let bytes = value.to_le_bytes();
        self.eval_write(address, size, std::array::from_fn(|i| (i < size as usize).then_some(bytes[i])))
    }

    /// One word of a `dma.get`: a store to it, except that a byte may have no
    /// value (spec/MEMORY.md §3.1).
    pub fn eval_copy_in(&self, address: u32, bytes: WordBytes) -> Result<Store, Illegal> {
        self.eval_write(address, 4, bytes)
    }

    fn eval_write(&self, address: u32, size: u32, bytes: WordBytes) -> Result<Store, Illegal> {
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
        Ok(Store { region, address, size, bytes })
    }

    pub fn commit_store(&mut self, store: Store) {
        debug_assert_eq!(store.region, Region::of(store.address));

        // Only the scratchpad can be written: eval_store refuses the rest.
        let Store { address, size, bytes, .. } = store;
        let (offset, size) = ((address - SCRATCHPAD_BASE) as usize, size as usize);
        self.scratchpad[offset..offset + size].copy_from_slice(&bytes[..size]);
    }

    /// Whether `address` may be a barrier's: a naturally aligned pair in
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
        let store = address_space.eval_store(address, size, value).unwrap();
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
        AddressSpace::new(Rc::new([0; ROM_SIZE])).eval_store(SCRATCHPAD_BASE + 1, 4, 0).ok();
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
