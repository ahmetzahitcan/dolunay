use crate::illegal::Illegal;

const ROM_ADDRESS: u32 = 0x0000_0000;
pub const ROM_SIZE: usize = 4096; // 4 KiB

/// The scratchpad's base and size (spec/MEMORY.md §1, §2). Placeholders:
/// temporary numbers until the maintainer decides them (spec/MEMORY.md §6,
/// item 1). Nothing else may assume their values.
pub const SCRATCHPAD_BASE: u32 = 0x1000_0000;
pub const SCRATCHPAD_SIZE: usize = 256 * 1024; // 256 KiB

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
    /// The bytes written, little-endian in the low `size` bytes; the rest are zero.
    value: u32,
}

/// One access to memory in one instruction: the bytes it reads or writes, and
/// the threads that make it. A load or store is one access per thread; an
/// atomic access is one for the whole active path (spec/ATOMICS.md §1). A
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
    rom: [u8; ROM_SIZE],
    /// Each byte of the scratchpad, `None` until something writes it: reading
    /// it before then is illegal (spec/MEMORY.md §2, "Initial contents").
    scratchpad: Vec<Option<u8>>,
}

/// The little-endian word at `offset` (RISC-V unprivileged ISA, "Memory").
/// The value of `bytes`, least significant first.
fn little_endian(bytes: impl Iterator<Item = u8>) -> u32 {
    bytes.enumerate().fold(0, |value, (i, b)| value | (b as u32) << (8 * i))
}

impl AddressSpace {
    pub fn new(rom: [u8; ROM_SIZE]) -> AddressSpace {
        AddressSpace { rom, scratchpad: vec![None; SCRATCHPAD_SIZE] }
    }

    /// The instruction word at `pc`. Code is fetched from the code region
    /// only; fetching from the scratchpad is illegal (spec/MEMORY.md §1).
    pub fn fetch(&self, pc: u32) -> Result<u32, Illegal> {
        match Region::of(pc) {
            Region::Scratchpad => Err(Illegal::FetchFromScratchpad),
            _ => self.load(pc, 4),
        }
    }

    /// The `size` bytes at `address`, little-endian, zero-extended. Reading a
    /// scratchpad byte that nothing has written is illegal (spec/MEMORY.md
    /// §2, "Initial contents").
    pub fn load(&self, address: u32, size: u32) -> Result<u32, Illegal> {
        debug_assert!(matches!(size, 1 | 2 | 4), "Invalid load size {size}");
        if !address.is_multiple_of(size) {
            unreachable!("Unaligned access reached address space!")
        }

        let size = size as usize;
        match Region::of(address) {
            Region::Rom => {
                let offset = (address - ROM_ADDRESS) as usize;
                Ok(little_endian(self.rom[offset..offset + size].iter().copied()))
            },
            Region::Scratchpad => {
                let offset = (address - SCRATCHPAD_BASE) as usize;
                let bytes: Option<Vec<u8>> = self.scratchpad[offset..offset + size].iter().copied().collect();
                bytes.map(|b| little_endian(b.into_iter())).ok_or(Illegal::UnwrittenMemory)
            },
            Region::Unmapped => Err(Illegal::UnmappedAddress),
        }
    }

    pub fn eval_store(&self, address: u32, size: u32, value: u32) -> Result<Store, Illegal> {
        debug_assert!(matches!(size, 1 | 2 | 4), "Invalid store size {size}");
        if !address.is_multiple_of(size) {
            unreachable!("Unaligned access reached address space!")
        }

        let value = value & (u32::MAX >> (32 - 8 * size));
        let region = Region::of(address);
        match region {
            Region::Rom => Err(Illegal::StoreToRom),
            Region::Scratchpad => Ok(Store { region, address, size, value }),
            Region::Unmapped => Err(Illegal::UnmappedAddress),
        }
    }

    pub fn commit_store(&mut self, store: Store) {
        debug_assert_eq!(store.region, Region::of(store.address));

        // Only the scratchpad can be written: eval_store refuses the rest.
        let Store { address, size, value, .. } = store;
        let offset = (address - SCRATCHPAD_BASE) as usize;
        for (i, b) in value.to_le_bytes().into_iter().take(size as usize).enumerate() {
            self.scratchpad[offset + i] = Some(b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load() {
        let mut rom = [0; ROM_SIZE];
        rom[..4].copy_from_slice(&[0x01, 0x02, 0x03, 0x04]);
        let address_space = AddressSpace::new(rom);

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
        let mut address_space = AddressSpace::new([0; ROM_SIZE]);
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
        let mut address_space = AddressSpace::new([0; ROM_SIZE]);
        assert_eq!(address_space.load(SCRATCHPAD_BASE, 1), Err(Illegal::UnwrittenMemory));
        store(&mut address_space, SCRATCHPAD_BASE, 1, 0x7F);
        assert_eq!(address_space.load(SCRATCHPAD_BASE, 1), Ok(0x7F));
        assert_eq!(address_space.load(SCRATCHPAD_BASE, 2), Err(Illegal::UnwrittenMemory));
        assert_eq!(address_space.load(SCRATCHPAD_BASE, 4), Err(Illegal::UnwrittenMemory));
    }

    #[test]
    fn fetching_from_the_scratchpad_is_illegal() {
        // spec/MEMORY.md §1: code is fetched from the code region only, even
        // when the scratchpad word is written.
        let mut address_space = AddressSpace::new([0; ROM_SIZE]);
        store(&mut address_space, SCRATCHPAD_BASE, 4, 0x0000_0013);
        assert_eq!(address_space.fetch(SCRATCHPAD_BASE), Err(Illegal::FetchFromScratchpad));
        assert_eq!(address_space.fetch(0), Ok(0));
    }

    // Callers must align addresses before they reach the address space.
    #[test]
    #[should_panic(expected = "Unaligned access reached address space!")]
    fn unaligned_load_panics() {
        AddressSpace::new([0; ROM_SIZE]).load(0x0000_0001, 4).ok();
    }

    #[test]
    #[should_panic(expected = "Unaligned access reached address space!")]
    fn unaligned_store_panics() {
        AddressSpace::new([0; ROM_SIZE]).eval_store(SCRATCHPAD_BASE + 1, 4, 0).ok();
    }
}
