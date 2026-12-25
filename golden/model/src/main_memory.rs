//! Main memory, an address space of its own (spec/MEMORY.md §1). No load, store
//! or fetch reaches it, only a transfer (§3), and the model has none yet.

use std::collections::BTreeMap;

use crate::geometry::MAIN_MEMORY_SIZE;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MainMemory {
    /// The words that have a value, by address. A byte has a value only if its
    /// whole word has, because the run's input and every transfer are whole
    /// words (spec/MEMORY.md §2, §3.1). Most words have none, so a machine is
    /// cheap to clone however large its main memory is.
    words: BTreeMap<u32, u32>,
}

impl MainMemory {
    /// Main memory that holds `input`, the run's input, from address 0. No other
    /// byte has a value (spec/MEMORY.md §2, "Initial contents").
    ///
    /// Panics: if `input` is not whole words, or is larger than main memory.
    pub fn new(input: &[u8]) -> Self {
        let (words, rest) = input.as_chunks();
        assert!(rest.is_empty(), "an input of {} bytes is not whole words", input.len());
        assert!(input.len() <= MAIN_MEMORY_SIZE, "an input of {} bytes does not fit in {MAIN_MEMORY_SIZE}", input.len());
        let words = words.iter().enumerate().map(|(i, &bytes)| (4 * i as u32, u32::from_le_bytes(bytes)));
        Self { words: words.collect() }
    }

    /// Each word that has a value, with its address, in order of address.
    pub fn words(&self) -> impl Iterator<Item = (u32, u32)> {
        self.words.iter().map(|(&address, &value)| (address, value))
    }
}
