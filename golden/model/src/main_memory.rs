//! Main memory, an address space of its own (spec/MEMORY.md §1). No load, store
//! or fetch reaches it, only a transfer (§3).

use std::collections::BTreeMap;

use crate::geometry::MAIN_MEMORY_SIZE;

/// The bytes of a word, `None` for one without a value.
pub type WordBytes = [Option<u8>; 4];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MainMemory {
    /// The words in which some byte has a value, by address. Most have none, so
    /// a machine is cheap to clone however large its main memory is.
    words: BTreeMap<u32, WordBytes>,
}

impl MainMemory {
    /// Main memory that holds `input`, the run's input, from address 0. No other
    /// byte has a value (spec/MEMORY.md §2, "Initial contents").
    ///
    /// Panics: if `input` is larger than main memory.
    pub fn new(input: &[u8]) -> Self {
        assert!(input.len() <= MAIN_MEMORY_SIZE, "an input of {} bytes does not fit in {MAIN_MEMORY_SIZE}", input.len());
        let words = input.chunks(4).map(|bytes| std::array::from_fn(|i| bytes.get(i).copied()));
        Self { words: (0..).step_by(4).zip(words).collect() }
    }

    /// The word at `address`, as a transfer copies it.
    pub fn read(&self, address: u32) -> WordBytes {
        self.words.get(&address).copied().unwrap_or_default()
    }

    /// Writes the word at `address`, as a transfer does.
    pub fn write(&mut self, address: u32, bytes: WordBytes) {
        debug_assert!(address.is_multiple_of(4) && (address as usize) < MAIN_MEMORY_SIZE, "no word at {address:#x}");
        // So that two main memories with the same contents are equal.
        if bytes == [None; 4] {
            self.words.remove(&address);
        } else {
            self.words.insert(address, bytes);
        }
    }

    /// Each word in which some byte has a value, with its address, in order of
    /// address.
    pub fn words(&self) -> impl Iterator<Item = (u32, WordBytes)> {
        self.words.iter().map(|(&address, &bytes)| (address, bytes))
    }
}
