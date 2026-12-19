//! The machine's geometry. Every other module reads it from here and assumes
//! nothing about its value (AGENTS.md §4).
//!
//! Threads per warp are decided (CONTRACT.md §2, Geometry); warps per machine
//! and the signals are not, and their values below are placeholders until
//! they are.

/// Threads per warp (CONTRACT.md §2, Geometry).
pub const THREADS_PER_WARP: usize = 32;

// Warps per machine. Placeholder.
pub const WARPS_PER_MACHINE: usize = 32;

/// How many signal IDs there are, 0 to this minus one. Provisional
/// (spec/RACES.md §3.1, §6.1).
pub const SIGNALS_PER_MACHINE: usize = 32;

/// The width of a signal's count in bits, at most 32. Provisional, and kept
/// small for the RTL (spec/RACES.md §3.1, §6.1).
pub const SIGNAL_COUNT_BITS: u32 = 16;

/// The PC every thread starts at. Placeholder: TBD until the memory map is
/// (spec/ISA.md §2).
pub const INITIAL_PC: u32 = 0;