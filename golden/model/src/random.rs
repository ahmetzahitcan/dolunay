//! Random numbers for tests: the same from the same seed, always.
//!
//! A failing random test prints its seed, and that seed must build the same
//! kernel again on every machine and with every version of Rust. So the
//! generator is our own:
//! - the standard library has none on stable Rust, and its unstable one takes
//!   no seed;
//! - the `rand` crate does not promise that `StdRng` gives the same numbers in
//!   its next version, and would be the model's only dependency in Rust.
//!
//! The generator is SplitMix64. The algorithm is from Steele, Lea and Flood,
//! "Fast splittable pseudorandom number generators", OOPSLA 2014
//! (<https://doi.org/10.1145/2660193.2660195>). The code follows Sebastiano
//! Vigna's version in C, in the public domain:
//! <https://prng.di.unimi.it/splitmix64.c>.
//!
//! A change to any function here changes what every seed gives.

pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ z >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ z >> 31
    }

    /// A number below `n`. The remainder favours the small ones, by less than
    /// `n` in 2^64: too little to matter to a test.
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    pub fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    pub fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }

    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            items.swap(i, self.below(i + 1));
        }
    }
}

#[test]
fn the_numbers_are_those_of_the_reference_code() {
    // What Vigna's splitmix64.c returns with x = 0.
    let mut random = Random::new(0);
    for expected in [0xE220_A839_7B1D_CDAF, 0x6E78_9E6A_A1B9_65F4, 0x06C4_5D18_8009_454F, 0xF88B_B8A8_724C_81EC] {
        assert_eq!(random.next(), expected);
    }
}
