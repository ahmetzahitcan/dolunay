//! The Dolunay golden model (`golden/CONTRACT.md`). Each file holds the tests
//! of its own code.

pub mod address_space;
pub mod control_unit;
pub mod float;
pub mod geometry;
pub mod illegal;
pub mod int_utils;
pub mod main_memory;
pub mod softfloat;
pub mod thread;
pub mod warp;
pub mod path;
pub mod races;
pub mod machine;
pub mod schedule;
pub mod signals;
pub mod transfers;
pub mod inspector;
pub mod observation;

#[cfg(test)]
mod naive_races;
#[cfg(test)]
mod random;
#[cfg(test)]
mod random_tests;
#[cfg(test)]
mod test_code;
