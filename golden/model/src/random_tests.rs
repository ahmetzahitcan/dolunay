//! Random kernels, each run in several interleavings, to test that the
//! interleaving changes nothing (spec/RACES.md §5.1–§5.2): a kernel that is
//! not illegal ends the same way in the same state, and one that is illegal is
//! illegal in every interleaving, though the act found first may differ.
//!
//! What each run says about races and broken splits gets a second opinion,
//! from `naive_races.rs`: a violation the model invents or misses in every
//! interleaving changes nothing between them.
//!
//! # How a kernel is made
//!
//! `Kernel::new` makes the choices for the whole kernel and puts the programs of
//! its warps together. `Builder` writes those programs, out of two things:
//!
//! - A **piece** (`random_piece`) is a few random instructions for one warp: an
//!   access, a `sig`, a `wait`, a branch, a divergence or a `yield`. Nothing
//!   makes it fit the others, so pieces race, break splits and deadlock.
//! - A **loop** (`add_loop`) is code for several warps that go round together,
//!   in step through signals. It is legal as it is built, and splits one signal
//!   many times, which pieces alone rarely do. In some loops there are
//!   **faults** (`inject_fault`): in one round, something else happens.
//!
//! The generator does not know whether what it made is legal, except for a
//! kernel of nothing but loops without faults (`Kernel::guaranteed_end`).

use std::cell::RefCell;
use std::ops::Range;

use crate::address_space::rom_of;
use crate::control_unit::decode;
use crate::encode::*;
use crate::geometry::{SIGNALS_PER_MACHINE, THREADS_PER_WARP, WARPS_PER_MACHINE};
use crate::illegal::Illegal;
use crate::machine::{Machine, Outcome};
use crate::naive_races;
use crate::random::Random;
use crate::schedule::{RoundRobin, Schedule};

// REG_*: the numbers of the registers a kernel uses, beside x20 and x21, which the
// words of `sig` and `wait` use. The words in encode.rs that set x5, x6, x10
// and x11 fix those four.

// Set once, before a warp's program starts:
const REG_WARP_ID: u32 = 5;
const REG_THREAD_ID: u32 = 6;
const REG_SCRATCHPAD: u32 = 10; // the address of the scratchpad, and so of block 0
const REG_WORD_ADDRESS: u32 = 11; // the thread's own word of block 0
const REG_BYTE_ADDRESS: u32 = 12; // the thread's own byte of block 0
const REG_HALF_ADDRESS: u32 = 16; // the thread's own halfword of block 0
const REG_PAIR_ADDRESS: u32 = 22; // the thread's own pair of words, of the pairs from block 0 on
const REG_COMPARED: u32 = 13; // what the warp's ID is compared with, to find the warp's own program

// What a program computes with. If a kernel is legal, every interleaving must leave
// the same values in all of them, so a wrong one shows even if nothing uses it.
const REG_LOADED: u32 = 7; // the last value a thread loaded for itself
const REG_PATH_VALUE: u32 = 8; // the last value the whole path got: the same on each of its threads
const REG_SUM: u32 = 9; // what stores write: the warp's ID + 1, plus the values loaded since
const REG_PATH_ADDRESS: u32 = 14; // where an atomic access or a barrier is: the same on the whole path
const REG_DIVERGE_AT: u32 = 15; // the thread ID from which on threads take another path

// For the loops (`add_loop`):
const REG_ROUNDS_LEFT: u32 = 17; // counts down to 0
const REG_TARGET: u32 = 18; // the target of the warp's next `wait` in the loop
const REG_FAULT_ROUND: u32 = 19; // the round a fault is in, to compare with `REG_ROUNDS_LEFT`

// The memory of a kernel, from the scratchpad's base on. *_OFFSET is where a part
// starts, in bytes. The parts, in order:
//
//   WARP_BLOCKS blocks  one for each warp: where pieces load and store
//   1 block             the accesses to the last of those can reach into this one
//   1 block             one word, which atomic accesses of every warp reduce into
//   1 block             word n holds n: the numbers of rounds that loops load
//   MAX_LOOPS blocks    one for each loop, for what its warps pass to each other
//   the barriers        of `random_divergence`, two words each
//
// Warp 0 writes every block before the other warps start, except in the few kernels
// that leave the memory unwritten. It does not write the barriers: `binit` does.

/// A block is a word per thread, so that each thread has a word of its own in it.
const BLOCK_SIZE: u32 = 4 * THREADS_PER_WARP as u32;
const WARP_BLOCKS: usize = 4;
const REDUCTION_OFFSET: u32 = BLOCK_SIZE * (WARP_BLOCKS as u32 + 1);
const ROUND_COUNTS_OFFSET: u32 = BLOCK_SIZE * (WARP_BLOCKS as u32 + 2);
const LOOP_BLOCKS_OFFSET: u32 = BLOCK_SIZE * (WARP_BLOCKS as u32 + 3);
const BLOCKS_WRITTEN_FIRST: u32 = (WARP_BLOCKS + 3 + MAX_LOOPS) as u32;
const BARRIERS_OFFSET: u32 = BLOCK_SIZE * BLOCKS_WRITTEN_FIRST;

/// How many divergences can be one inside the other.
const MAX_DIVERGENCE_DEPTH: u32 = 2;
/// Enough that no two barriers a warp uses at once are the same: a divergence has
/// up to four parts, and each can diverge again, so 1 + 4 + 16 + ... of them.
const BARRIERS_PER_WARP: u32 = ((1 << (2 * MAX_DIVERGENCE_DEPTH)) - 1) / 3;

// The signals of a kernel, by ID: first those that pieces use, then the one that
// says the memory is written, then two for each loop.

const PIECE_SIGNALS: usize = 3;
const MEMORY_READY_SIGNAL: u32 = PIECE_SIGNALS as u32;
const FIRST_LOOP_SIGNAL: u32 = MEMORY_READY_SIGNAL + 1;
const SIGNALS_USED: usize = FIRST_LOOP_SIGNAL as usize + 2 * MAX_LOOPS;

/// The most loops a kernel has.
const MAX_LOOPS: usize = 2;
/// The most rounds a loop has. The least is 2: with one, nothing goes round.
const MAX_ROUNDS: usize = 6;

/// The funct7 of each atomic operation, for `wamo`.
const ATOMIC_OPS: [u32; 8] = [ADD, XOR, OR, AND, MIN, MAX, MINU, MAXU];

struct Kernel {
    words: Vec<u32>,
    /// The warps that do more than execute `wdone`: 0 to this minus one.
    warps: usize,
    budget: u64,
    /// How its reference run must end, if the generator knows.
    guaranteed_end: Option<End>,
}

/// Builds a kernel along one imagined interleaving: each piece of code goes to
/// the end of a random warp's program, after everything built before it. So a
/// `wait` for a count that has been reached there cannot deadlock.
struct Builder<'r> {
    random: &'r mut Random,
    programs: Vec<Vec<u32>>,
    /// How many loops the kernel has, built or not.
    loops: usize,
    /// How many faults the loops built so far have.
    faults: usize,
    /// How many `sig`s have been built on each signal.
    counts: [u32; SIGNALS_USED],
    /// How often, in percent, a warp accesses a block other than its own.
    sharing: usize,
    /// Whether every warp makes its accesses, `binit` and `bsync` included, from
    /// the same four words on.
    crowded: bool,
    /// Whether only one warp sends each signal that is not a loop's, so that no
    /// split of it is broken.
    owned_signals: bool,
    /// The operation most reductions of this kernel use.
    reduction: u32,
}

impl Builder<'_> {
    /// Where an access of `warp` goes, from the thread's word of the first block:
    /// to the warp's own block, or sometimes to another, where it can race.
    fn random_offset(&mut self, warp: usize) -> i32 {
        if self.crowded {
            return 4 * self.random.below(4) as i32;
        }
        let block = if self.random.chance(self.sharing) { self.random.below(WARP_BLOCKS) } else { warp };
        // Sometimes a few words on, so that not the same threads meet.
        let shift = if self.random.chance(20) { self.random.below(4) } else { 0 };
        BLOCK_SIZE as i32 * block as i32 + 4 * shift as i32
    }

    /// A load, a store or an atomic access. A load adds what it loads to `REG_SUM`,
    /// and `REG_SUM` is what is stored: so one wrong value spreads, and shows in the
    /// final state.
    fn random_access(&mut self, warp: usize) -> Vec<u32> {
        let at = self.random_offset(warp);
        if self.crowded {
            return match self.random.below(10) {
                // One word of each pair, and not the other.
                0..=3 => vec![sw(REG_SUM, REG_PAIR_ADDRESS, at)],
                4..=6 => Self::path_load(at),
                _ => self.random_atomic(at),
            };
        }
        match self.random.below(12) {
            0..=2 => vec![lw(REG_LOADED, REG_WORD_ADDRESS, at), add(REG_SUM, REG_SUM, REG_LOADED)],
            3..=5 => vec![sw(REG_SUM, REG_WORD_ADDRESS, at)],
            6 => {
                let byte = at + self.random.below(4) as i32;
                match self.random.below(3) {
                    0 => vec![sb(REG_SUM, REG_BYTE_ADDRESS, byte)],
                    1 => vec![lb(REG_LOADED, REG_BYTE_ADDRESS, byte), add(REG_SUM, REG_SUM, REG_LOADED)],
                    _ => vec![lbu(REG_LOADED, REG_BYTE_ADDRESS, byte), add(REG_SUM, REG_SUM, REG_LOADED)],
                }
            }
            10..=11 => {
                let half = at + 2 * self.random.below(2) as i32;
                match self.random.below(4) {
                    0..=1 => vec![sh(REG_SUM, REG_HALF_ADDRESS, half)],
                    2 => vec![lh(REG_LOADED, REG_HALF_ADDRESS, half), add(REG_SUM, REG_SUM, REG_LOADED)],
                    _ => vec![lhu(REG_LOADED, REG_HALF_ADDRESS, half), add(REG_SUM, REG_SUM, REG_LOADED)],
                }
            }
            7 => Self::path_load(at),
            8 => self.random_atomic(at),
            _ => {
                let op = if self.random.chance(90) { self.reduction } else { self.random.pick(&ATOMIC_OPS) };
                let address = addi(REG_PATH_ADDRESS, REG_SCRATCHPAD, REDUCTION_OFFSET as i32);
                vec![address, wamo(op, 0, REG_SUM, REG_PATH_ADDRESS)]
            }
        }
    }

    /// A load of one word by every thread of the path.
    fn path_load(at: i32) -> Vec<u32> {
        vec![lw(REG_PATH_VALUE, REG_SCRATCHPAD, at), add(REG_SUM, REG_SUM, REG_PATH_VALUE)]
    }

    /// An atomic access to one word, with any operation.
    fn random_atomic(&mut self, at: i32) -> Vec<u32> {
        let op = self.random.pick(&ATOMIC_OPS);
        let rd = if self.random.chance(50) { REG_PATH_VALUE } else { 0 };
        vec![addi(REG_PATH_ADDRESS, REG_SCRATCHPAD, at), wamo(op, rd, REG_SUM, REG_PATH_ADDRESS)]
    }

    /// For a `sig` or a `wait` that is not part of a loop: one time in ten, if
    /// the kernel has loops, the signal of one, so that something outside a loop
    /// disturbs it. Otherwise nothing, and the caller picks another signal.
    fn maybe_loop_signal(&mut self) -> Option<usize> {
        let is_chosen = self.loops > 0 && self.random.chance(10);
        is_chosen.then(|| FIRST_LOOP_SIGNAL as usize + self.random.below(2 * self.loops))
    }

    /// A `sig`. No code, if only one warp sends each signal and `warp` has none.
    fn random_sig(&mut self, warp: usize) -> Vec<u32> {
        let id = match self.maybe_loop_signal() {
            Some(id) => id,
            None if !self.owned_signals => self.random.below(PIECE_SIGNALS),
            None if warp < PIECE_SIGNALS => warp,
            None => return Vec::new(),
        };
        self.counts[id] += 1;
        sig(id as u32).to_vec()
    }

    /// A `wait`, for a count that the `sig`s built so far reach, or rarely for
    /// one more.
    fn random_wait(&mut self) -> Vec<u32> {
        let id = self.maybe_loop_signal().unwrap_or_else(|| self.random.below(PIECE_SIGNALS));
        let count = self.counts[id];
        let target = match self.random.below(100) {
            // Perhaps never reached.
            0..=1 => count + 1,
            // Everything so far, most often: that orders the most.
            2..=79 => count,
            _ => self.random.below(count as usize + 1) as u32,
        };
        wait(id as u32, target).to_vec()
    }

    /// The path of the threads `threads` splits into two to four parts, each
    /// executes something on its own, and they combine again. `depth` counts
    /// the splits around this one, and `barrier` is its own among the warp's. A
    /// crowded kernel has no such barriers, and uses words every warp accesses.
    fn random_divergence(&mut self, warp: usize, threads: Range<usize>, depth: u32, barrier: u32) -> Vec<u32> {
        // The first thread of each part but the first.
        let mut limits: Vec<usize> =
            (0..1 + self.random.below(3)).map(|_| threads.start + 1 + self.random.below(threads.len() - 1)).collect();
        limits.sort();
        limits.dedup();
        let starts = std::iter::once(threads.start).chain(limits.iter().copied());
        let ends = limits.iter().copied().chain([threads.end]);

        let mut parts = Vec::new();
        for (i, (start, end)) in starts.zip(ends).enumerate() {
            let mut part = self.random_access(warp);
            if self.random.chance(30) {
                part.extend(self.random_sig(warp));
            }
            if self.random.chance(20) {
                part.push(YIELD);
            }
            if depth + 1 < MAX_DIVERGENCE_DEPTH && end - start > 1 && self.random.chance(25) {
                part.extend(self.random_divergence(warp, start..end, depth + 1, 4 * barrier + 1 + i as u32));
            }
            parts.push(part);
        }

        if self.crowded && depth == 0 {
            self.random_visit(warp, parts.last_mut().expect("a split has two parts"));
        }

        // Each part but the last is skipped by the threads after it, and ends
        // by jumping over the others.
        let mut code = parts.pop().expect("a split has two parts");
        for (part, &limit) in parts.iter().zip(&limits).rev() {
            let over_part = 4 * (part.len() as i32 + 2);
            let over_others = 4 * (code.len() as i32 + 1);
            let mut before = vec![addi(REG_DIVERGE_AT, 0, limit as i32), bgeu(REG_THREAD_ID, REG_DIVERGE_AT, over_part)];
            before.extend(part);
            before.push(j(over_others));
            before.extend(code);
            code = before;
        }

        let pair = if self.crowded {
            self.random_offset(warp) & !7
        } else {
            let owner = if self.random.chance(5) { 0 } else { warp };
            (BARRIERS_OFFSET + 8 * (BARRIERS_PER_WARP * owner as u32 + barrier)) as i32
        };
        let pair = addi(REG_PATH_ADDRESS, REG_SCRATCHPAD, pair);
        [&[pair, binit(REG_PATH_ADDRESS)][..], &code, &[pair, bsync(REG_PATH_ADDRESS)]].concat()
    }

    /// Lets another warp make an access while `last`, the last part of a split
    /// of `warp`, waits for it. The other parts are then blocked, most often.
    fn random_visit(&mut self, warp: usize, last: &mut Vec<u32>) {
        let visitor = (warp + 1 + self.random.below(self.programs.len() - 1)) % self.programs.len();
        if warp.max(visitor) >= PIECE_SIGNALS {
            return; // one of them has no signal of its own
        }
        self.counts[warp] += 1;
        self.counts[visitor] += 1;
        last.extend([&sig(warp as u32)[..], &wait(visitor as u32, self.counts[visitor])].concat());
        let visit = [&wait(warp as u32, self.counts[warp])[..], &self.random_access(visitor), &sig(visitor as u32)].concat();
        self.programs[visitor].extend(visit);
    }

    /// `binit`, `bsync` or both, on words that other pieces load and store: a
    /// barrier is nothing but its two words (spec/BARRIERS.md §2).
    fn random_barrier(&mut self, warp: usize) -> Vec<u32> {
        let pair = self.random_offset(warp) & !7;
        let (binit, bsync) = (binit(REG_PATH_ADDRESS), bsync(REG_PATH_ADDRESS));
        let mut code = vec![addi(REG_PATH_ADDRESS, REG_SCRATCHPAD, pair)];
        code.extend(match self.random.below(4) {
            0..=1 => vec![binit, bsync],
            2 => vec![binit],
            _ => vec![bsync],
        });
        code
    }

    /// An access that the whole path skips, unless a word it loads is the warp's
    /// ID: so a wrong value can change which instructions are executed.
    fn random_branch(&mut self, warp: usize) -> Vec<u32> {
        let access = self.random_access(warp);
        let at = self.random_offset(warp);
        let over_access = 4 * (access.len() as i32 + 1);
        let mut code = vec![lw(REG_PATH_VALUE, REG_SCRATCHPAD, at), bne(REG_PATH_VALUE, REG_WARP_ID, over_access)];
        code.extend(access);
        code
    }

    /// A few random instructions for `warp`, for the caller to put in its program.
    fn random_piece(&mut self, warp: usize) -> Vec<u32> {
        if self.crowded {
            return match self.random.below(100) {
                0..=14 => self.random_barrier(warp),
                // Its threads are blocked while other warps access the barrier.
                15..=29 => self.random_divergence(warp, 0..THREADS_PER_WARP, 0, 0),
                30..=79 => self.random_access(warp),
                80..=89 => self.random_sig(warp),
                _ => self.random_wait(),
            };
        }
        match self.random.below(100) {
            0..=44 => self.random_access(warp),
            45..=62 => self.random_sig(warp),
            63..=80 => self.random_wait(),
            81..=88 => self.random_branch(warp),
            89..=96 => self.random_divergence(warp, 0..THREADS_PER_WARP, 0, 0),
            _ => vec![YIELD],
        }
    }

    /// Adds the kernel's loop number `n` to the programs of two or more warps,
    /// which go round it together. Each of them gets:
    ///
    /// ```text
    ///       lw   REG_ROUNDS_LEFT, <the word that holds the number of rounds>
    ///       li   REG_TARGET, 0
    /// loop: <the warp's body>
    ///       addi REG_ROUNDS_LEFT, REG_ROUNDS_LEFT, -1
    ///       bne  REG_ROUNDS_LEFT, x0, loop
    /// ```
    ///
    /// The bodies keep the warps in step, in one of two ways:
    /// - a **pipeline** (spec/RACES.md §3.1): one warp writes the loop's block and
    ///   sends `full`; the others wait for that, read it and send `empty`; and the
    ///   first waits for all of them before it writes again;
    /// - a **barrier** (spec/RACES.md §6): each warp writes bytes of its own, waits
    ///   for all, reads the bytes of another, and waits for all again.
    ///
    /// A count never goes down, so each round waits for a higher target than the
    /// last, and splits the signal once more.
    ///
    /// All the warps enter the loop at this moment of the imagined interleaving.
    /// So it is legal and cannot deadlock, unless it has a fault or something
    /// outside it uses its signals.
    fn add_loop(&mut self, n: usize) {

        /// Makes something else happen at one instruction of a loop, `code`, in one
        /// round. Either `warp` skips it:
        ///
        /// ```text
        ///       addi REG_FAULT_ROUND, x0, <round>
        ///       beq  REG_ROUNDS_LEFT, REG_FAULT_ROUND, next
        ///       <code>
        /// next:
        /// ```
        ///
        /// or it executes a random piece before it:
        ///
        /// ```text
        ///       addi REG_FAULT_ROUND, x0, <round>
        ///       bne  REG_ROUNDS_LEFT, REG_FAULT_ROUND, next
        ///       <piece>
        /// next: <code>
        /// ```
        ///
        /// Nothing here knows what that causes, and often it is harmless. The
        /// rounds count down, so round 1 is the last.
        fn inject_fault(builder: &mut Builder<'_>, warp: usize, round: i32, code: &mut Vec<u32>) {
            let is_now = addi(REG_FAULT_ROUND, 0, round);
            *code = if builder.random.chance(50) {
                let over_code = 4 * (code.len() as i32 + 1);
                [&[is_now, beq(REG_ROUNDS_LEFT, REG_FAULT_ROUND, over_code)], &code[..]].concat()
            } else {
                let piece = builder.random_piece(warp);
                let over_piece = 4 * (piece.len() as i32 + 1);
                [&[is_now, bne(REG_ROUNDS_LEFT, REG_FAULT_ROUND, over_piece)], &piece[..], code].concat()
            };
        }

        let mut warps: Vec<usize> = (0..self.programs.len()).collect();
        self.random.shuffle(&mut warps);
        warps.truncate(2 + self.random.below(warps.len() - 1));
        let rounds = 2 + self.random.below(MAX_ROUNDS - 1) as i32;
        let is_pipeline = self.random.chance(50);
        // A race would often end the run before a split is broken.
        let has_accesses = self.random.chance(50);

        let block = (LOOP_BLOCKS_OFFSET + BLOCK_SIZE * n as u32) as i32;
        let signal = FIRST_LOOP_SIGNAL + 2 * n as u32;
        let others = warps.len() as i32 - 1;

        // The body of each warp. Its place among the warps says what it does.
        let mut bodies = Vec::new();
        for place in 0..warps.len() {
            // What is written differs between rounds, so that a read of the
            // wrong round shows.
            let next = add(REG_SUM, REG_SUM, REG_ROUNDS_LEFT);
            let mix = add(REG_SUM, REG_SUM, REG_LOADED);
            bodies.push(if is_pipeline {
                // spec/RACES.md §3.1: the first warp produces.
                let (full, empty) = (signal, signal + 1);
                if place == 0 {
                    let write = if has_accesses { vec![next, sw(REG_SUM, REG_WORD_ADDRESS, block)] } else { vec![] };
                    let next_target = addi(REG_TARGET, REG_TARGET, others);
                    [&write[..], &sig(full), &[next_target], &wait_register(empty, REG_TARGET)].concat()
                } else {
                    let read = if has_accesses { vec![lw(REG_LOADED, REG_WORD_ADDRESS, block), mix] } else { vec![] };
                    let next_target = addi(REG_TARGET, REG_TARGET, 1);
                    [&[next_target], &wait_register(full, REG_TARGET)[..], &read, &sig(empty)].concat()
                }
            } else {
                // spec/RACES.md §6: a barrier between the writes and the reads
                // of a round, and one before the writes of the next. Each warp
                // writes a byte per thread, in words of its own.
                let bytes = |place: usize| block + (THREADS_PER_WARP * place) as i32;
                let other = (place + 1 + self.random.below(warps.len() - 1)) % warps.len();
                let store = sb(REG_SUM, REG_BYTE_ADDRESS, bytes(place));
                let load = lb(REG_LOADED, REG_BYTE_ADDRESS, bytes(other));
                let write = if has_accesses { vec![next, store] } else { vec![] };
                let read = if has_accesses { vec![load, mix] } else { vec![] };
                let next_target = addi(REG_TARGET, REG_TARGET, others + 1);
                let barrier = [&sig(signal)[..], &[next_target], &wait_register(signal, REG_TARGET)].concat();
                [write, barrier.clone(), read, barrier].concat()
            });
        }

        // The faults. Each instruction of a body becomes a list of its own, which a
        // fault adds to: so a second fault at the same instruction takes the first
        // as a whole, and no branch of one lands inside another.
        let mut bodies: Vec<Vec<Vec<u32>>> =
            bodies.into_iter().map(|body| body.into_iter().map(|word| vec![word]).collect()).collect();
        let faults = if self.random.chance(33) { 1 + self.random.below(3) } else { 0 };
        for _ in 0..faults {
            let place = self.random.below(warps.len());
            let at = self.random.below(bodies[place].len());
            let round = 1 + self.random.below(rounds as usize) as i32;
            inject_fault(self, warps[place], round, &mut bodies[place][at]);
        }
        self.faults += faults;

        // The code around each body.
        let rounds_at = ROUND_COUNTS_OFFSET as i32 + 4 * rounds;
        for (body, &warp) in bodies.iter().zip(&warps) {
            let body = body.concat();
            let back = -4 * (body.len() as i32 + 1);
            let program = &mut self.programs[warp];
            program.extend([lw(REG_ROUNDS_LEFT, REG_SCRATCHPAD, rounds_at), addi(REG_TARGET, 0, 0)]);
            program.extend(body);
            program.extend([addi(REG_ROUNDS_LEFT, REG_ROUNDS_LEFT, -1), bne(REG_ROUNDS_LEFT, 0, back)]);
        }
        // What a `wait` built after the loop can wait for. A fault can make it too
        // much, and then that `wait` may never end.
        let sigs = if is_pipeline { [rounds, rounds * others] } else { [2 * rounds * (others + 1), 0] };
        for (id, sigs) in (signal as usize..).zip(sigs) {
            self.counts[id] += sigs as u32;
        }
    }
}

impl Kernel {
    /// A random kernel. Every warp executes the same code from address 0:
    /// ```text
    /// the warps the kernel does not use: wdone
    /// set the registers every piece relies on
    /// warp 0: write the memory, sig MEMORY_READY_SIGNAL, its program, wdone
    /// warp 1: wait MEMORY_READY_SIGNAL, its program, wdone
    /// ...
    /// ```
    /// where each warp skips the parts of the others. A few kernels never write
    /// the memory, so that a load reads an unwritten word.
    fn new(random: &mut Random) -> Self {
        let warps = 2 + random.below(3);
        let writes_memory = random.chance(95);
        let only_loops = writes_memory && random.chance(5);
        // Few pieces, so that some of these kernels are legal.
        let crowded = !only_loops && random.chance(25);
        let pieces = if only_loops { 0 } else if crowded { 2 + random.below(5) } else { 4 + random.below(20) };
        let loops = match random.below(100) {
            // Its number of rounds would be an unwritten word.
            _ if !writes_memory => 0,
            0..=9 => MAX_LOOPS,
            10..=39 => 1,
            _ => only_loops as usize,
        };
        let sharing = random.pick(&[0, 5, 20, 60]);
        let owned_signals = random.chance(50);
        let reduction = random.pick(&ATOMIC_OPS);
        let endless = (!only_loops && random.chance(4)).then(|| random.below(warps));
        // Enough for every kernel that ends, or sometimes not.
        let budget = if !only_loops && random.chance(5) { 20 + random.below(60) as u64 } else { 2000 };

        let programs = vec![Vec::new(); warps];
        let counts = [0; SIGNALS_USED];
        let mut builder = Builder { random, programs, loops, faults: 0, counts, sharing, crowded, owned_signals, reduction };
        // Where the loops are among the pieces.
        let mut order = vec![false; pieces];
        order.resize(pieces + loops, true);
        builder.random.shuffle(&mut order);
        let mut loops_built = 0;
        for is_loop in order {
            if is_loop {
                builder.add_loop(loops_built);
                loops_built += 1;
            } else {
                let warp = builder.random.below(warps);
                let code = builder.random_piece(warp);
                builder.programs[warp].extend(code);
            }
        }
        let Builder { mut programs, faults, .. } = builder;
        if let Some(warp) = endless {
            programs[warp].push(J_SELF);
        }

        // The unused warps finish at once.
        let mut words = vec![CSRR_X5_XWARPID];
        words.extend([addi(REG_COMPARED, 0, warps as i32), bltu(REG_WARP_ID, REG_COMPARED, 8), WDONE]);

        // The remaining warps.
        words.extend([
            CSRR_X6_XTHRID,
            LUI_X10_SCRATCHPAD,
            SLLI_X11_X6_2,
            add(REG_PAIR_ADDRESS, REG_WORD_ADDRESS, REG_WORD_ADDRESS),
            add(REG_PAIR_ADDRESS, REG_PAIR_ADDRESS, REG_SCRATCHPAD),
            add(REG_WORD_ADDRESS, REG_WORD_ADDRESS, REG_SCRATCHPAD),
            add(REG_BYTE_ADDRESS, REG_THREAD_ID, REG_SCRATCHPAD),
            add(REG_HALF_ADDRESS, REG_BYTE_ADDRESS, REG_THREAD_ID),
        ]);
        words.extend([addi(REG_LOADED, 0, 0), addi(REG_PATH_VALUE, 0, 0), addi(REG_SUM, REG_WARP_ID, 1)]);
        for (warp, program) in programs.iter().enumerate() {
            let mut code = Vec::new();
            if writes_memory && warp == 0 {
                let blocks = (0..BLOCKS_WRITTEN_FIRST).map(|block| (BLOCK_SIZE * block) as i32);
                code.extend(blocks.map(|at| sw(REG_THREAD_ID, REG_WORD_ADDRESS, at)));
                if crowded {
                    // Barriers to start with, on the words every access is near.
                    code.extend([0, 8].map(|pair| [addi(REG_PATH_ADDRESS, REG_SCRATCHPAD, pair), binit(REG_PATH_ADDRESS)]).concat());
                }
                code.extend(sig(MEMORY_READY_SIGNAL));
            } else if writes_memory {
                code.extend(wait(MEMORY_READY_SIGNAL, 1));
            }
            code.extend(program);
            code.push(WDONE);
            let next_warp = 4 * (code.len() as i32 + 1);
            words.extend([addi(REG_COMPARED, 0, warp as i32), bne(REG_WARP_ID, REG_COMPARED, next_warp)]);
            words.extend(code);
        }
        // Loops alone are legal, and the budget is enough for them.
        let guaranteed_end = (only_loops && faults == 0).then_some(End::AllWdone);
        Self { words, warps, budget, guaranteed_end }
    }

    fn print(&self) {
        eprintln!("{} warps, a budget of {}:", self.warps, self.budget);
        for (i, &word) in self.words.iter().enumerate() {
            eprintln!("{:#6x}  {word:08x}  {:x?}", 4 * i, decode(word).expect("a kernel holds instructions only"));
        }
    }
}

struct LowestFirst;

impl Schedule for LowestFirst {
    fn next(&mut self, runnable: &[usize]) -> usize {
        runnable[0]
    }
}

struct HighestFirst;

impl Schedule for HighestFirst {
    fn next(&mut self, runnable: &[usize]) -> usize {
        runnable[runnable.len() - 1]
    }
}

struct RandomTurns(Random);

impl Schedule for RandomTurns {
    fn next(&mut self, runnable: &[usize]) -> usize {
        self.0.pick(runnable)
    }
}

/// Always the first warp of the list that can run, so that one warp runs as
/// far as it can before the next.
struct Priorities(Vec<usize>);

impl Priorities {
    /// The warps of a kernel in a random order, and then the others.
    fn new(random: &mut Random, warps: usize) -> Self {
        let mut order: Vec<usize> = (0..WARPS_PER_MACHINE).collect();
        random.shuffle(&mut order[..warps]);
        Self(order)
    }
}

impl Schedule for Priorities {
    fn next(&mut self, runnable: &[usize]) -> usize {
        self.0.iter().copied().find(|warp| runnable.contains(warp)).expect("the list has every warp")
    }
}

/// How the reference run of a kernel ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    AllWdone,
    Timeout,
    Race,
    BrokenSplit,
    Deadlock,
    OtherIllegal,
}

impl End {
    const ALL: [End; 6] =
        [End::AllWdone, End::Timeout, End::Race, End::BrokenSplit, End::Deadlock, End::OtherIllegal];

    fn of(outcome: &Outcome) -> Self {
        match outcome {
            Outcome::AllWdone => End::AllWdone,
            Outcome::Timeout => End::Timeout,
            Outcome::Illegal { violation, .. } => match violation.rule {
                Illegal::Race => End::Race,
                Illegal::BrokenSplit => End::BrokenSplit,
                Illegal::EveryWarpWaiting => End::Deadlock,
                _ => End::OtherIllegal,
            },
        }
    }

    fn is_illegal(self) -> bool {
        !matches!(self, End::AllWdone | End::Timeout)
    }
}

/// Prints the kernel if a check fails, or the model panics, while it runs.
struct OnPanic<'k> {
    seed: u64,
    kernel: &'k Kernel,
    order: RefCell<String>,
}

impl Drop for OnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("seed {}, order: {}", self.seed, self.order.borrow());
            self.kernel.print();
        }
    }
}

/// Runs the kernel of `seed` in the reference order and in others, checks that
/// they agree and that the second opinion does, and returns how it ended in
/// each, the reference first.
fn check_seed(seed: u64) -> Vec<End> {
    let mut random = Random::new(seed);
    let kernel = Kernel::new(&mut random);
    let on_panic = OnPanic { seed, kernel: &kernel, order: RefCell::new("round robin".into()) };

    let machine = Machine::new(rom_of(&kernel.words), kernel.budget);
    let (outcome, reference) = naive_races::run(machine.clone(), &mut RoundRobin::new());
    let reference = reference.close().unwrap();
    let end = End::of(&outcome);
    if let Some(guaranteed) = kernel.guaranteed_end {
        assert_eq!(end, guaranteed, "the generator guarantees another end than {outcome:?}");
    }
    let mut ends = vec![end];

    let mut compare = |order: String, schedule: &mut dyn FnMut(&[usize]) -> usize| {
        *on_panic.order.borrow_mut() = order;
        let (other, end) = naive_races::run(machine.clone(), &mut Closure(schedule));
        if End::of(&outcome).is_illegal() {
            assert!(End::of(&other).is_illegal(), "the reference run ends as {outcome:?}, and this one as {other:?}");
        } else {
            assert_eq!(other, outcome, "the outcomes differ");
            end.close().unwrap().assert_same_state(&reference);
        }
        ends.push(End::of(&other));
    };
    compare("lowest first".into(), &mut |runnable| LowestFirst.next(runnable));
    compare("highest first".into(), &mut |runnable| HighestFirst.next(runnable));
    for _ in 0..3 {
        let seed = random.next();
        let mut turns = RandomTurns(Random::new(seed));
        compare(format!("random turns from {seed}"), &mut |runnable| turns.next(runnable));
        let mut priorities = Priorities::new(&mut random, kernel.warps);
        compare(format!("priorities {:?}", &priorities.0[..kernel.warps]), &mut |runnable| priorities.next(runnable));
    }
    ends
}

/// A schedule from a function, since `Machine::run` takes one type.
struct Closure<'f>(&'f mut dyn FnMut(&[usize]) -> usize);

impl Schedule for Closure<'_> {
    fn next(&mut self, runnable: &[usize]) -> usize {
        (self.0)(runnable)
    }
}

/// Checks `count` kernels from seed `first` on, on `host_threads` host threads.
/// Returns how many reference runs ended in each way, in the order of
/// `End::ALL`, and how many illegal kernels were illegal in different ways in
/// different orders.
fn check_seeds(first: u64, count: u64, host_threads: u64) -> ([usize; End::ALL.len()], usize) {
    let mut counts = [0; End::ALL.len()];
    let mut differ = 0;
    std::thread::scope(|scope| {
        let checks: Vec<_> = (0..host_threads)
            .map(|i| {
                let seeds = (first + i..first + count).step_by(host_threads as usize);
                scope.spawn(move || seeds.map(check_seed).collect::<Vec<_>>())
            })
            .collect();
        for ends in checks.into_iter().flat_map(|c| c.join().expect("a kernel failed; it is printed above")) {
            counts[ends[0] as usize] += 1;
            differ += ends.iter().any(|&end| end != ends[0]) as usize;
        }
    });
    (counts, differ)
}

#[test]
fn the_kernels_fit_the_geometry() {
    assert!(WARP_BLOCKS >= 4, "each warp of a kernel has a block of its own");
    assert!(SIGNALS_USED <= SIGNALS_PER_MACHINE && WARPS_PER_MACHINE >= 4);
    assert!(MAX_ROUNDS < THREADS_PER_WARP, "a block has a word for each number of rounds");
    assert!(THREADS_PER_WARP % 4 == 0, "no two warps of a loop write to one word");
    assert!(BARRIERS_OFFSET + 8 * BARRIERS_PER_WARP * 4 <= 2048, "every offset is an immediate");
}

#[test]
fn the_interleaving_of_a_random_kernel_changes_nothing() {
    const KERNELS: u64 = 1000;
    let (counts, differ) = check_seeds(0, KERNELS, 8);
    // Kernels that all end alike would test little. The seeds are fixed, so
    // only a change to the generator or the model moves these.
    for (end, at_least) in [
        (End::AllWdone, 250),
        (End::Timeout, 16),
        (End::Race, 200),
        (End::BrokenSplit, 36),
        (End::Deadlock, 19),
        (End::OtherIllegal, 20),
    ] {
        assert!(counts[end as usize] >= at_least, "{end:?} is too rare: {counts:?}");
    }
    assert!(differ > 0, "no kernel is illegal in different ways");
}

/// For long runs: `RANDOM_COUNT` kernels from seed `RANDOM_SEED` on, best with
/// `cargo test --release`.
#[test]
#[ignore = "a long run, by hand"]
fn random_kernels_from_the_environment() {
    let from = |name: &str, default| std::env::var(name).map_or(default, |v| v.parse().expect("a number"));
    let host_threads = std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2));
    let (counts, differ) = check_seeds(from("RANDOM_SEED", 0), from("RANDOM_COUNT", 1000), host_threads as u64);
    for end in End::ALL {
        println!("{end:?}: {}", counts[end as usize]);
    }
    println!("illegal in different ways: {differ}");
}
