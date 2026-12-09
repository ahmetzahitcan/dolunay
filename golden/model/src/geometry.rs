//! The machine's geometry. Every other module reads it from here and assumes
//! nothing about its value (AGENTS.md §4).
//!
//! Threads per warp are decided (CONTRACT.md §2, Geometry); warps per machine
//! are not, and their value below is a placeholder until they are.

/// Threads per warp (CONTRACT.md §2, Geometry).
pub const THREADS_PER_WARP: usize = 32;

// Warps per machine. Placeholder.
pub const WARPS_PER_MACHINE: usize = 32;

/// The PC every thread starts at. Placeholder: TBD until the memory map is
/// (spec/ISA.md §2).
pub const INITIAL_PC: u32 = 0;