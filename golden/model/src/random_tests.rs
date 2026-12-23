//! Random kernels, each run in several interleavings, to test that the
//! interleaving changes nothing (spec/RACES.md §5.1–§5.2): a kernel that is
//! not illegal ends the same way in the same state, and one that is illegal is
//! illegal in every interleaving, though the act found first may differ.
//!
//! What each run says about races and broken splits gets a second opinion,
//! from `naive_races.rs`: a violation the model invents or misses in every
//! interleaving changes nothing between them.

use std::cell::RefCell;
use std::ops::Range;

use crate::control_unit::decode;
use crate::geometry::{SIGNALS_PER_MACHINE, THREADS_PER_WARP, WARPS_PER_MACHINE};
use crate::illegal::Illegal;
use crate::machine::{Machine, Outcome};
use crate::naive_races;
use crate::random::Random;
use crate::schedule::{RoundRobin, Schedule};
use crate::test_code::*;

// The registers of a kernel, beside x20 and x21, which `sig` and `wait` use.
const WARP: u32 = 5; // the warp's ID
const THREAD: u32 = 6; // the thread's ID
const LOADED: u32 = 7; // the last word a thread loaded
const SHARED: u32 = 8; // the last word every thread of the path got
const MIXED: u32 = 9; // the sum of everything loaded: what is stored
const BASE: u32 = 10; // the scratchpad's base
const WORDS: u32 = 11; // the thread's word of the first block
const BYTES: u32 = 12; // the thread's byte of the first block
const POINTER: u32 = 14; // the address of an atomic access or a barrier
const LIMIT: u32 = 15; // the thread ID a split is made at
const HALVES: u32 = 16; // the thread's halfword of the first block
const ROUNDS: u32 = 17; // how many rounds of a loop are left
const TARGET: u32 = 18; // the target of a loop's next `wait`
const FAULT: u32 = 19; // the round of a loop in which something goes wrong

/// A block is a word per thread.
const BLOCK: u32 = 4 * THREADS_PER_WARP as u32;
/// The blocks loads and stores use. One more follows, which their offsets
/// reach into.
const BLOCKS: usize = 4;
/// Where the word that every warp reduces into is, in a block of its own.
const REDUCED: u32 = BLOCK * (BLOCKS as u32 + 1);
/// The block the number of rounds of each loop is loaded from: only warp 0
/// writes it, before the others start, and its word n holds n.
const COUNTS: u32 = BLOCK * (BLOCKS as u32 + 2);
/// The blocks of the loops, one each.
const LOOP_BLOCKS: u32 = BLOCK * (BLOCKS as u32 + 3);
/// The most loops a kernel has.
const LOOPS: usize = 2;
const BLOCKS_WRITTEN: u32 = (BLOCKS + 3 + LOOPS) as u32;
/// Where the barriers are.
const BARRIERS: u32 = BLOCK * BLOCKS_WRITTEN;
/// How deep a split can be inside others, and so how many barriers a warp
/// needs, so that no two it uses at once are the same: a split has up to four
/// parts, and each can split again.
const DEPTH: u32 = 2;
const BARRIERS_PER_WARP: u32 = ((1 << (2 * DEPTH)) - 1) / 3;

/// Kernels send signals 0 to `SIGNALS` - 1, and `READY` when the memory is
/// written.
const SIGNALS: usize = 3;
const READY: u32 = SIGNALS as u32;
/// The first of the loops' signals, two each.
const LOOP_SIGNALS: u32 = READY + 1;
const ALL_SIGNALS: usize = LOOP_SIGNALS as usize + 2 * LOOPS;
const MOST_ROUNDS: usize = 6;

const ATOMICS: [u32; 8] = [ADD, XOR, OR, AND, MIN, MAX, MINU, MAXU];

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
    /// How many things go wrong in the loops built so far.
    faults: usize,
    /// How many `sig`s have been built on each signal.
    counts: [u32; ALL_SIGNALS],
    /// How often, in percent, a warp accesses a block other than its own.
    sharing: usize,
    /// Whether only one warp sends each signal that is not a loop's, so that no
    /// split of it is broken.
    owned_signals: bool,
    /// The operation most reductions of this kernel use.
    reduction: u32,
}

impl Builder<'_> {
    fn offset(&mut self, warp: usize) -> i32 {
        let block = if self.random.chance(self.sharing) { self.random.below(BLOCKS) } else { warp };
        // Sometimes a few words on, so that not the same threads meet.
        let shift = if self.random.chance(20) { self.random.below(4) } else { 0 };
        BLOCK as i32 * block as i32 + 4 * shift as i32
    }

    /// A random access to memory.
    fn access(&mut self, warp: usize) -> Vec<u32> {
        let at = self.offset(warp);
        match self.random.below(12) {
            0..=2 => vec![lw(LOADED, WORDS, at), add(MIXED, MIXED, LOADED)],
            3..=5 => vec![sw(MIXED, WORDS, at)],
            6 => {
                let byte = at + self.random.below(4) as i32;
                match self.random.below(3) {
                    0 => vec![sb(MIXED, BYTES, byte)],
                    1 => vec![lb(LOADED, BYTES, byte), add(MIXED, MIXED, LOADED)],
                    _ => vec![lbu(LOADED, BYTES, byte), add(MIXED, MIXED, LOADED)],
                }
            }
            10..=11 => {
                let half = at + 2 * self.random.below(2) as i32;
                match self.random.below(4) {
                    0..=1 => vec![sh(MIXED, HALVES, half)],
                    2 => vec![lh(LOADED, HALVES, half), add(MIXED, MIXED, LOADED)],
                    _ => vec![lhu(LOADED, HALVES, half), add(MIXED, MIXED, LOADED)],
                }
            }
            7 => vec![lw(SHARED, BASE, at), add(MIXED, MIXED, SHARED)],
            8 => {
                let op = self.random.pick(&ATOMICS);
                let rd = if self.random.chance(50) { SHARED } else { 0 };
                vec![addi(POINTER, BASE, at), wamo(op, rd, MIXED, POINTER)]
            }
            _ => {
                let op = if self.random.chance(90) { self.reduction } else { self.random.pick(&ATOMICS) };
                vec![addi(POINTER, BASE, REDUCED as i32), wamo(op, 0, MIXED, POINTER)]
            }
        }
    }

    /// Sometimes, a signal of a loop, for a piece that is not part of it.
    fn loop_signal(&mut self) -> Option<usize> {
        let is_chosen = self.loops > 0 && self.random.chance(10);
        is_chosen.then(|| LOOP_SIGNALS as usize + self.random.below(2 * self.loops))
    }

    fn sig(&mut self, warp: usize) -> Vec<u32> {
        let id = match self.loop_signal() {
            Some(id) => id,
            None if !self.owned_signals => self.random.below(SIGNALS),
            None if warp < SIGNALS => warp,
            None => return Vec::new(),
        };
        self.counts[id] += 1;
        sig(id as u32).to_vec()
    }

    fn wait(&mut self) -> Vec<u32> {
        let id = self.loop_signal().unwrap_or_else(|| self.random.below(SIGNALS));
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
    /// the splits around this one, and `barrier` is its own among the warp's.
    fn diverge(&mut self, warp: usize, threads: Range<usize>, depth: u32, barrier: u32) -> Vec<u32> {
        // The first thread of each part but the first.
        let mut limits: Vec<usize> =
            (0..1 + self.random.below(3)).map(|_| threads.start + 1 + self.random.below(threads.len() - 1)).collect();
        limits.sort();
        limits.dedup();
        let starts = std::iter::once(threads.start).chain(limits.iter().copied());
        let ends = limits.iter().copied().chain([threads.end]);

        let mut parts = Vec::new();
        for (i, (start, end)) in starts.zip(ends).enumerate() {
            let mut part = self.access(warp);
            if self.random.chance(30) {
                part.extend(self.sig(warp));
            }
            if self.random.chance(20) {
                part.push(YIELD);
            }
            if depth + 1 < DEPTH && end - start > 1 && self.random.chance(25) {
                part.extend(self.diverge(warp, start..end, depth + 1, 4 * barrier + 1 + i as u32));
            }
            parts.push(part);
        }

        // Each part but the last is skipped by the threads after it, and ends
        // by jumping over the others.
        let mut code = parts.pop().expect("a split has two parts");
        for (part, &limit) in parts.iter().zip(&limits).rev() {
            let mut before = vec![addi(LIMIT, 0, limit as i32), bgeu(THREAD, LIMIT, 4 * (part.len() as i32 + 2))];
            before.extend(part);
            before.push(j(4 * (code.len() as i32 + 1)));
            before.extend(code);
            code = before;
        }

        let owner = if self.random.chance(5) { 0 } else { warp };
        let pair = BARRIERS + 8 * (BARRIERS_PER_WARP * owner as u32 + barrier);
        let pair = addi(POINTER, BASE, pair as i32);
        [&[pair, binit(POINTER)][..], &code, &[pair, bsync(POINTER)]].concat()
    }

    /// An access that depends on a word the whole path loads.
    fn branch(&mut self, warp: usize) -> Vec<u32> {
        let access = self.access(warp);
        let at = self.offset(warp);
        let mut code = vec![lw(SHARED, BASE, at), bne(SHARED, WARP, 4 * (access.len() as i32 + 1))];
        code.extend(access);
        code
    }

    fn piece(&mut self, warp: usize) -> Vec<u32> {
        match self.random.below(100) {
            0..=44 => self.access(warp),
            45..=62 => self.sig(warp),
            63..=80 => self.wait(),
            81..=88 => self.branch(warp),
            89..=96 => self.diverge(warp, 0..THREADS_PER_WARP, 0, 0),
            _ => vec![YIELD],
        }
    }

    /// The kernel's loop number `n`: some warps go round together, so that each
    /// of its signals is split once or twice a round. They all enter it at this
    /// moment of the imagined interleaving, so it is legal and cannot deadlock,
    /// unless something goes wrong in it or another piece uses its signals.
    fn go_round(&mut self, n: usize) {

        /// In one round of a loop, `warp` skips `code`, or executes something else
        /// before it. Often that is harmless.
        fn go_wrong(s: &mut Builder<'_>, warp: usize, round: i32, code: &mut Vec<u32>) {
            let is_now = addi(FAULT, 0, round);
            *code = if s.random.chance(50) {
                [&[is_now, beq(ROUNDS, FAULT, 4 * (code.len() as i32 + 1))], &code[..]].concat()
            } else {
                let piece = s.piece(warp);
                [&[is_now, bne(ROUNDS, FAULT, 4 * (piece.len() as i32 + 1))], &piece[..], code].concat()
            };
        }

        let mut warps: Vec<usize> = (0..self.programs.len()).collect();
        self.random.shuffle(&mut warps);
        warps.truncate(2 + self.random.below(warps.len() - 1));
        let rounds = 2 + self.random.below(MOST_ROUNDS - 1) as i32;
        let is_pipeline = self.random.chance(50);
        // A race would often end the run before a split is broken.
        let has_accesses = self.random.chance(50);

        let block = (LOOP_BLOCKS + BLOCK * n as u32) as i32;
        let signal = LOOP_SIGNALS + 2 * n as u32;
        let others = warps.len() as i32 - 1;

        // What each warp executes in a round.
        let mut bodies = Vec::new();
        for place in 0..warps.len() {
            // What is written differs between rounds, so that a read of the
            // wrong round shows.
            let next = add(MIXED, MIXED, ROUNDS);
            let mix = add(MIXED, MIXED, LOADED);
            bodies.push(if is_pipeline {
                // spec/RACES.md §3.1: the first warp produces.
                let (full, empty) = (signal, signal + 1);
                if place == 0 {
                    let write = if has_accesses { vec![next, sw(MIXED, WORDS, block)] } else { vec![] };
                    [&write[..], &sig(full), &[addi(TARGET, TARGET, others)], &wait_register(empty, TARGET)].concat()
                } else {
                    let read = if has_accesses { vec![lw(LOADED, WORDS, block), mix] } else { vec![] };
                    [&[addi(TARGET, TARGET, 1)], &wait_register(full, TARGET)[..], &read, &sig(empty)].concat()
                }
            } else {
                // spec/RACES.md §6: a barrier between the writes and the reads
                // of a round, and one before the writes of the next. Each warp
                // writes a byte per thread, in words of its own.
                let bytes = |place: usize| block + (THREADS_PER_WARP * place) as i32;
                let other = (place + 1 + self.random.below(warps.len() - 1)) % warps.len();
                let write = if has_accesses { vec![next, sb(MIXED, BYTES, bytes(place))] } else { vec![] };
                let read = if has_accesses { vec![lb(LOADED, BYTES, bytes(other)), mix] } else { vec![] };
                let barrier = [&sig(signal)[..], &[addi(TARGET, TARGET, others + 1)], &wait_register(signal, TARGET)].concat();
                [write, barrier.clone(), read, barrier].concat()
            });
        }

        // The code at each instruction of a body, so that what goes wrong at one
        // is not in the middle of what goes wrong at another.
        let mut bodies: Vec<Vec<Vec<u32>>> =
            bodies.into_iter().map(|body| body.into_iter().map(|word| vec![word]).collect()).collect();
        let faults = if self.random.chance(33) { 1 + self.random.below(3) } else { 0 };
        for _ in 0..faults {
            let place = self.random.below(warps.len());
            let at = self.random.below(bodies[place].len());
            let round = 1 + self.random.below(rounds as usize) as i32;
            go_wrong(self, warps[place], round, &mut bodies[place][at]);
        }
        self.faults += faults;

        for (body, &warp) in bodies.iter().zip(&warps) {
            let body = body.concat();
            let back = -4 * (body.len() as i32 + 1);
            let program = &mut self.programs[warp];
            program.extend([lw(ROUNDS, BASE, COUNTS as i32 + 4 * rounds), addi(TARGET, 0, 0)]);
            program.extend(body);
            program.extend([addi(ROUNDS, ROUNDS, -1), bne(ROUNDS, 0, back)]);
        }
        let sigs = if is_pipeline { [rounds, rounds * others] } else { [2 * rounds * (others + 1), 0] };
        for (id, sigs) in (signal as usize..).zip(sigs) {
            self.counts[id] += sigs as u32;
        }
    }
}

impl Kernel {
    fn new(random: &mut Random) -> Self {
        let warps = 2 + random.below(3);
        let writes_memory = random.chance(95);
        let only_loops = writes_memory && random.chance(5);
        let pieces = if only_loops { 0 } else { 4 + random.below(20) };
        let loops = match random.below(100) {
            // Its number of rounds would be an unwritten word.
            _ if !writes_memory => 0,
            0..=9 => LOOPS,
            10..=39 => 1,
            _ => only_loops as usize,
        };
        let sharing = random.pick(&[0, 5, 20, 60]);
        let owned_signals = random.chance(50);
        let reduction = random.pick(&ATOMICS);
        let endless = (!only_loops && random.chance(4)).then(|| random.below(warps));
        // Enough for every kernel that ends, or sometimes not.
        let budget = if !only_loops && random.chance(5) { 20 + random.below(60) as u64 } else { 2000 };

        let programs = vec![Vec::new(); warps];
        let counts = [0; ALL_SIGNALS];
        let mut builder = Builder { random, programs, loops, faults: 0, counts, sharing, owned_signals, reduction };
        // Where the loops are among the pieces.
        let mut order = vec![false; pieces];
        order.resize(pieces + loops, true);
        builder.random.shuffle(&mut order);
        let mut loops_built = 0;
        for is_loop in order {
            if is_loop {
                builder.go_round(loops_built);
                loops_built += 1;
            } else {
                let warp = builder.random.below(warps);
                let code = builder.piece(warp);
                builder.programs[warp].extend(code);
            }
        }
        let Builder { mut programs, faults, .. } = builder;
        if let Some(warp) = endless {
            programs[warp].push(J_SELF);
        }

        // The unused warps finish at once.
        let mut words = vec![CSRR_X5_XWARPID, addi(13, 0, warps as i32), bltu(WARP, 13, 8), WDONE];

        // The remaining warps.
        words.extend([CSRR_X6_XTHRID, LUI_X10_SCRATCHPAD, SLLI_X11_X6_2, add(WORDS, WORDS, BASE), add(BYTES, THREAD, BASE), add(HALVES, BYTES, THREAD)]);
        words.extend([addi(LOADED, 0, 0), addi(SHARED, 0, 0), addi(MIXED, WARP, 1)]);
        for (warp, program) in programs.iter().enumerate() {
            let mut code = Vec::new();
            if writes_memory && warp == 0 {
                code.extend((0..BLOCKS_WRITTEN).map(|block| sw(THREAD, WORDS, (BLOCK * block) as i32)));
                code.extend(sig(READY));
            } else if writes_memory {
                code.extend(wait(READY, 1));
            }
            code.extend(program);
            code.push(WDONE);
            words.extend([addi(13, 0, warp as i32), bne(WARP, 13, 4 * (code.len() as i32 + 1))]);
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
fn check(seed: u64) -> Vec<End> {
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
fn check_all(first: u64, count: u64, host_threads: u64) -> ([usize; End::ALL.len()], usize) {
    let mut counts = [0; End::ALL.len()];
    let mut differ = 0;
    std::thread::scope(|scope| {
        let checks: Vec<_> = (0..host_threads)
            .map(|i| {
                let seeds = (first + i..first + count).step_by(host_threads as usize);
                scope.spawn(move || seeds.map(check).collect::<Vec<_>>())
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
    assert!(BLOCKS >= 4, "each warp of a kernel has a block of its own");
    assert!(ALL_SIGNALS <= SIGNALS_PER_MACHINE && WARPS_PER_MACHINE >= 4);
    assert!(MOST_ROUNDS < THREADS_PER_WARP, "a block has a word for each number of rounds");
    assert!(THREADS_PER_WARP % 4 == 0, "no two warps of a loop write to one word");
    assert!(BARRIERS + 8 * BARRIERS_PER_WARP * 4 <= 2048, "every offset is an immediate");
}

#[test]
fn the_interleaving_of_a_random_kernel_changes_nothing() {
    const KERNELS: u64 = 1000;
    let (counts, differ) = check_all(0, KERNELS, 8);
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
    let (counts, differ) = check_all(from("RANDOM_SEED", 0), from("RANDOM_COUNT", 1000), host_threads as u64);
    for end in End::ALL {
        println!("{end:?}: {}", counts[end as usize]);
    }
    println!("illegal in different ways: {differ}");
}
