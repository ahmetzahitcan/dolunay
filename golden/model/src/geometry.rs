//! The machine's geometry. Every other module reads it from here and assumes
//! nothing about its value (AGENTS.md §4).
//!
//! Threads per warp are decided (CONTRACT.md §2, Geometry). Everything else
//! here is not, and its value is a placeholder until it is.

/// Threads per warp (CONTRACT.md §2, Geometry).
pub const THREADS_PER_WARP: usize = 32;

/// Warps per machine. Placeholder: as many as the RTL has, so that both can run
/// the same kernel.
pub const WARPS_PER_MACHINE: usize = 8;

/// How many signal IDs there are, 0 to this minus one. Provisional
/// (spec/RACES.md §3.1, §6.1).
pub const SIGNALS_PER_MACHINE: usize = 32;

/// The width of a signal's count in bits, at most 32. Provisional, and kept
/// small for the RTL (spec/RACES.md §3.1, §6.1).
pub const SIGNAL_COUNT_BITS: u32 = 16;

/// How many bits of a transfer's handle hold the ID of the warp that issued it;
/// the rest hold the transfer's count (spec/MEMORY.md §3.2). Placeholder: TBD
/// with the number of warps (spec/MEMORY.md §6, item 4).
pub const HANDLE_WARP_ID_BITS: u32 = 5;

/// The PC every thread starts at. Placeholder: TBD until the memory map is
/// (spec/ISA.md §2).
pub const INITIAL_PC: u32 = 0;

/// The scratchpad's base and size (spec/MEMORY.md §1, §2). Placeholders:
/// temporary numbers until the maintainer decides them (spec/MEMORY.md §6,
/// item 1). Nothing else may assume their values.
pub const SCRATCHPAD_BASE: u32 = 0x1000_0000;
pub const SCRATCHPAD_SIZE: usize = 256 * 1024; // 256 KiB

/// Main memory's size in bytes; its addresses start at 0 (spec/MEMORY.md §1).
/// Placeholder: TBD (spec/MEMORY.md §6, item 2).
pub const MAIN_MEMORY_SIZE: usize = 16 * 1024 * 1024; // 16 MiB
