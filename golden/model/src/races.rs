//! Finds races between warps (spec/RACES.md §4) in the run the machine takes,
//! with vector clocks (§5.2). The checker only watches the run: it is no part
//! of the machine's state, and the observation never shows it.
//!
//! Not written yet: the split rule of signals (§3.1).

use std::collections::BTreeMap;

use crate::address_space::{Access, AccessKind, AtomicOp, Region};
use crate::geometry::{SCRATCHPAD_BASE, SCRATCHPAD_SIZE, SIGNALS_PER_MACHINE, WARPS_PER_MACHINE};
use crate::illegal::{Illegal, Violation};
use crate::signals::SignalTarget;
use crate::warp::Step;

/// For each warp, the latest of its times that happens before the holder of
/// the clock. A warp's time advances at each `sig` it executes, the only
/// instruction whose past another warp can come after.
type Clock = [u32; WARPS_PER_MACHINE];

fn join(clock: &mut Clock, other: &Clock) {
    for (time, other) in clock.iter_mut().zip(other) {
        *time = (*time).max(*other);
    }
}

/// An earlier instruction that an illegal one breaks a rule together with: a
/// `with` line of the observation (CONTRACT.md §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Earlier {
    pub warp_id: usize,
    /// The threads whose access touches `word`, bit t for thread t.
    pub threads: u32,
    pub pc: u32,
    /// The address of the word both access.
    pub word: u32,
}

/// What an access does to a word, as far as races go (spec/RACES.md §2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// A load.
    ReadOnly,
    /// A store, or an atomic access that returns the old value.
    /// if `exempt` is not None; the atomic operations of kind `exempt`
    /// do not trigger a race so long as they have the same exemption.
    ReadWrite{ exempt: Option<AtomicOp>},
}

impl Role {
    fn of(kind: AccessKind) -> Self {
        match kind {
            AccessKind::Load => Role::ReadOnly,
            AccessKind::Store | AccessKind::Atomic { discards_old: false, .. } => Role::ReadWrite{ exempt: None },
            AccessKind::Atomic { op, discards_old: true } => Role::ReadWrite { exempt: Some(op) },
        }
    }

    /// Whether an access in this role conflicts with one in `other` from
    /// another warp on the same word.
    fn conflicts_with(self, other: Role) -> bool {
        match (self, other) {
            (Role::ReadOnly, Role::ReadOnly) => false,
            (Role::ReadWrite { exempt: Some(this) }, Role::ReadWrite { exempt: Some(that) }) => this != that,
            _ => true,
        }
    }
}

/// What a warp's instruction did to one word.
#[derive(Debug, Clone, Copy)]
struct Past {
    /// The number of the turn it took in the run.
    turn: u64,
    /// The warp's time at the instruction.
    time: u32,
    threads: u32,
    pc: u32,
}

/// The accesses to one word that a later one can race with. A race-free write
/// comes after every access before it, so whatever races with one of those
/// races with the write too, and they can be forgotten. An exempt atomic
/// access need not come after the others of its operation, so it replaces
/// nothing but its own warp's earlier one of the same operation.
///
/// Not done, to return to if the checker's memory becomes a problem: `reads`
/// keeps a read of every warp since the last write, so a table that every warp
/// reads costs up to one entry per warp for each of its words. A new read could
/// drop the remembered reads that happen before it, as FastTrack does
/// (spec/RACES.md §5.2): whatever races with one of those races with the new
/// read too. Only unordered reads would then pile up. A `with` line would
/// still name the same access, since the new read is the later one.
#[derive(Debug, Clone, Default)]
struct Word {
    /// The last write, with its warp.
    last_write: Option<(usize, Past)>,
    /// Since that write, by warp: the latest read of each.
    reads: BTreeMap<usize, Past>,
    /// Since that write, by warp: its latest exempt atomic access of each
    /// operation. An earlier one of another operation stays, since an access
    /// exempt against the later one may still race with it.
    exempt: BTreeMap<usize, Vec<(AtomicOp, Past)>>,
}

#[derive(Debug, Clone)]
pub struct RaceChecker {
    clocks: [Clock; WARPS_PER_MACHINE],
    /// For each signal, by *j* - 1: the join of the clocks of its first *j*
    /// `sig`s.
    joins: [Vec<Clock>; SIGNALS_PER_MACHINE],
    /// The `wait` each warp waits in, until the `sig` that ends it.
    waits: [Option<SignalTarget>; WARPS_PER_MACHINE],
    /// One per word of the scratchpad, by [`word_index`]. A slice, not an
    /// array: cloning a boxed array may build it on the stack first.
    words: Box<[Word]>,
    /// How many turns have been recorded.
    turns: u64,
}

impl Default for RaceChecker {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether the checker looks at `access`. Nothing writes the ROM, so nothing
/// races there.
fn is_checked(access: &Access) -> bool {
    Region::of(access.address) != Region::Rom
}

/// The addresses of the words `access` touches, ascending.
fn words_of(access: &Access) -> impl Iterator<Item = u32> + use<> {
    let first = access.address & !3;
    (first..access.address + access.size).step_by(4)
}

/// Where the word at `address` is in the checker's `words`.
///
/// Panics: if `address` is not in the scratchpad. It is the only memory that
/// two warps can race on so far, and a new one must not go unchecked.
fn word_index(address: u32) -> usize {
    assert_eq!(Region::of(address), Region::Scratchpad, "no record of the word at {address:#x}");
    (address - SCRATCHPAD_BASE) as usize / 4
}

impl RaceChecker {
    pub fn new() -> Self {
        // Each warp starts at a time no other warp has seen.
        let clocks = std::array::from_fn(|warp_id| {
            let mut clock = [0; WARPS_PER_MACHINE];
            clock[warp_id] = 1;
            clock
        });
        Self {
            clocks,
            joins: std::array::from_fn(|_| Vec::new()),
            waits: [None; WARPS_PER_MACHINE],
            words: vec![Word::default(); SCRATCHPAD_SIZE / 4].into_boxed_slice(),
            turns: 0,
        }
    }

    /// Checks `step`, the next of warp `warp_id`, against every instruction
    /// recorded so far. A race is returned with the earlier access it is with
    /// (CONTRACT.md §4).
    pub fn check(&self, warp_id: usize, step: &Step) -> Result<(), (Violation, Earlier)> {
        // The accesses are in order of thread ID, so the first that races is
        // the first offender's.
        for access in step.accesses().iter().filter(|a| is_checked(a)) {
            for word in words_of(access) {
                let Some((warp_id, past)) = self.latest_racing(warp_id, word, Role::of(access.kind)) else { continue };
                let violation = if step.accesses_once_for_the_path() {
                    Illegal::Race.into()
                } else {
                    Illegal::Race.with_culprit(access.thread_ids[0])
                };
                let Past { threads, pc, .. } = past;
                return Err((violation, Earlier { warp_id, threads, pc, word }));
            }
        }
        Ok(())
    }

    /// The latest access to `word` in the run that races with one in `role` by
    /// warp `warp_id`, and its warp.
    fn latest_racing(&self, warp_id: usize, word: u32, role: Role) -> Option<(usize, Past)> {
        let Word { last_write, reads, exempt } = &self.words[word_index(word)];
        let clock = &self.clocks[warp_id];
        let writes = last_write.iter().map(|&(warp, past)| (warp, Role::ReadWrite{ exempt: None }, past));
        let reads = reads.iter().map(|(&warp, &past)| (warp, Role::ReadOnly, past));
        let exempt = exempt
            .iter()
            .flat_map(|(&warp, of_warp)| of_warp.iter().map(move |&(op, past)| (warp, Role::ReadWrite { exempt: Some(op) }, past)));
        writes
            .chain(reads)
            .chain(exempt)
            // A warp has seen all of its own times, so it never races with
            // itself.
            .filter(|&(warp, other, past)| role.conflicts_with(other) && past.time > clock[warp])
            .max_by_key(|&(_, _, past)| past.turn)
            .map(|(warp, _, past)| (warp, past))
    }

    /// Records `step`, which [`RaceChecker::check`] accepted and the machine
    /// is about to commit.
    pub fn record(&mut self, warp_id: usize, step: &Step) {
        self.record_accesses(warp_id, step);
        if let Some(id) = step.sig() {
            self.record_sig(warp_id, id);
        }
        if let Some(target) = step.wait() {
            self.record_wait(warp_id, target);
        }
    }

    fn record_accesses(&mut self, warp_id: usize, step: &Step) {
        // By word, the threads that read it, and the threads that write it
        // with their exemption.
        let mut reads: BTreeMap<u32, u32> = BTreeMap::new();
        let mut writes: BTreeMap<u32, (Option<AtomicOp>, u32)> = BTreeMap::new();
        for access in step.accesses().iter().filter(|a| is_checked(a)) {
            let threads: u32 = access.thread_ids.iter().fold(0, |mask, tid| mask | 1 << tid);
            for word in words_of(access) {
                match Role::of(access.kind) {
                    Role::ReadOnly => *reads.entry(word).or_default() |= threads,
                    Role::ReadWrite { exempt } => writes.entry(word).or_insert((exempt, 0)).1 |= threads,
                }
            }
        }

        let time = self.clocks[warp_id][warp_id];
        let past = |threads| Past { turn: self.turns, time, threads, pc: step.pc() };
        // The reads first: a `bsync` reads the word it writes, and recording a
        // write forgets the reads before it.
        for (address, threads) in reads {
            self.words[word_index(address)].reads.insert(warp_id, past(threads));
        }
        for (address, (exempt, threads)) in writes {
            let word = &mut self.words[word_index(address)];
            match exempt {
                Some(op) => {
                    let of_warp = word.exempt.entry(warp_id).or_default();
                    of_warp.retain(|&(other, _)| other != op);
                    of_warp.push((op, past(threads)));
                }
                None => *word = Word { last_write: Some((warp_id, past(threads))), ..Word::default() },
            }
        }
        self.turns += 1;
    }

    /// Everything the warp did up to this `sig` happens before every `wait`
    /// that counts it (spec/RACES.md §3, edge 4).
    fn record_sig(&mut self, warp_id: usize, id: usize) {
        let mut joined = self.joins[id].last().copied().unwrap_or([0; WARPS_PER_MACHINE]);
        join(&mut joined, &self.clocks[warp_id]);
        self.joins[id].push(joined);
        // What the warp does from here on is after the `sig`.
        self.clocks[warp_id][warp_id] += 1;

        let ended = SignalTarget { id, target: self.joins[id].len() as u32 };
        for (clock, wait) in self.clocks.iter_mut().zip(&mut self.waits) {
            if *wait == Some(ended) {
                join(clock, &joined);
                *wait = None;
            }
        }
    }

    fn record_wait(&mut self, warp_id: usize, target: SignalTarget) {
        // A target of zero waits for no `sig`.
        let Some(last) = (target.target as usize).checked_sub(1) else { return };
        match self.joins[target.id].get(last) {
            Some(joined) => join(&mut self.clocks[warp_id], joined),
            None => self.waits[warp_id] = Some(target),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

use super::*;
    use crate::address_space::{AddressSpace, ROM_SIZE};
    use crate::geometry::SCRATCHPAD_BASE;
    use crate::control_unit::{decode, Csr, Instruction};
    use crate::geometry::THREADS_PER_WARP;
    use crate::inspector::Inspector;
    use crate::machine::{Machine, Outcome};
    use crate::schedule::Schedule;

    const CSRR_X5_XWARPID: u32 = 0xCC0022F3; // csrrs x5, xwarpid, x0
    const CSRR_X6_XTHRID: u32 = 0xCC102373; // csrrs x6, xthrid, x0
    const LUI_X10_SCRATCHPAD: u32 = SCRATCHPAD_BASE | 10 << 7 | 0x37;
    const SLLI_X11_X6_2: u32 = 0x00231593;
    const WDONE: u32 = 0x0000000B; // spec/ISA.md §4

    // The registers the prelude sets, each thread's own.
    const WORDS: u32 = 11; // the thread's word: SCRATCHPAD_BASE + 4 * xthrid
    const BYTES: u32 = 12; // the thread's byte: SCRATCHPAD_BASE + xthrid

    fn addi(rd: u32, rs1: u32, imm: u32) -> u32 {
        imm << 20 | rs1 << 15 | rd << 7 | 0x13
    }
    fn add(rd: u32, rs1: u32, rs2: u32) -> u32 {
        rs2 << 20 | rs1 << 15 | rd << 7 | 0x33
    }
    /// Loads into x7.
    fn lw(rs1: u32, imm: u32) -> u32 {
        imm << 20 | rs1 << 15 | 2 << 12 | 7 << 7 | 0x03
    }
    /// Stores x5, the warp's ID.
    fn sw(rs1: u32, imm: u32) -> u32 {
        (imm >> 5) << 25 | 5 << 20 | rs1 << 15 | 2 << 12 | (imm & 31) << 7 | 0x23
    }
    fn sb(rs1: u32, imm: u32) -> u32 {
        (imm >> 5) << 25 | 5 << 20 | rs1 << 15 | (imm & 31) << 7 | 0x23
    }
    /// Branches forward by `offset`, below 2 KiB.
    fn bne(rs1: u32, rs2: u32, offset: u32) -> u32 {
        (offset >> 5 & 63) << 25 | rs2 << 20 | rs1 << 15 | 1 << 12 | (offset >> 1 & 15) << 8 | 0x63
    }
    const ADD: u32 = 0b0000000; // spec/ISA.md §4
    const OR: u32 = 0b0100000;
    /// `wamo.<op> rd, x5, (x10)`: every thread's operand is its warp's ID, on
    /// the first word of the scratchpad.
    fn wamo(funct7: u32, rd: u32) -> u32 {
        funct7 << 25 | 5 << 20 | 10 << 15 | rd << 7 | 0x5B
    }
    fn binit(rs1: u32) -> u32 {
        rs1 << 15 | 1 << 12 | 0x0B
    }
    /// `sig` on signal `id`, through x20.
    fn sig(id: u32) -> [u32; 2] {
        [addi(20, 0, id), 20 << 15 | 0x500B]
    }
    /// `wait` for signal `id` to reach `target`, through x20 and x21.
    fn wait(id: u32, target: u32) -> [u32; 3] {
        [addi(20, 0, id), addi(21, 0, target), 21 << 20 | 20 << 15 | 0x105B]
    }

    /// A machine whose warp w executes `programs[w]` and then `wdone`, and
    /// where the warps past the last program only execute `wdone`; and the PC
    /// each program starts at.
    fn machine_of(programs: &[&[u32]]) -> (Machine, Vec<u32>) {
        let mut words = vec![
            CSRR_X5_XWARPID, CSRR_X6_XTHRID, LUI_X10_SCRATCHPAD, SLLI_X11_X6_2,
            add(WORDS, WORDS, 10), add(BYTES, 6, 10),
        ];
        let mut starts = Vec::new();
        for (warp_id, program) in programs.iter().enumerate() {
            words.push(addi(13, 0, warp_id as u32));
            words.push(bne(5, 13, 4 * (program.len() as u32 + 2)));
            starts.push(4 * words.len() as u32);
            words.extend_from_slice(program);
            words.push(WDONE);
        }
        words.push(WDONE);

        let mut rom = [0; ROM_SIZE];
        for (i, w) in words.iter().enumerate() {
            rom[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
        }
        (Machine::new(AddressSpace::new(Rc::new(rom)), 200), starts)
    }

    /// Picks the first warp of the list that can run, and the lowest ID once
    /// none of them can.
    struct Prefer(&'static [usize]);

    impl Schedule for Prefer {
        fn next(&mut self, runnable: &[usize]) -> usize {
            self.0.iter().copied().find(|wid| runnable.contains(wid)).unwrap_or(runnable[0])
        }
    }

    fn run(machine: &Machine, order: &'static [usize]) -> (Outcome, Inspector) {
        machine.clone().run(&mut Prefer(order))
    }

    const ALL_THREADS: u32 = u32::MAX >> (32 - THREADS_PER_WARP);

    fn race(warp_id: usize, pc: u32, culprit: Option<usize>, with: Earlier) -> Outcome {
        let violation = Violation { rule: Illegal::Race, culprit };
        Outcome::Illegal { warp_id, threads: ALL_THREADS, pc, violation, with: vec![with] }
    }

    #[test]
    fn the_hand_encoded_words_are_what_they_say() {
        use Instruction::*;
        assert_eq!(decode(CSRR_X5_XWARPID), Some(Csrrs { rd: 5, rs1: 0, csr: Csr::XWARPID }));
        assert_eq!(decode(CSRR_X6_XTHRID), Some(Csrrs { rd: 6, rs1: 0, csr: Csr::XTHRID }));
        assert_eq!(decode(LUI_X10_SCRATCHPAD), Some(Lui { rd: 10, imm: SCRATCHPAD_BASE }));
        assert_eq!(decode(SLLI_X11_X6_2), Some(Slli { rd: 11, rs1: 6, imm: 2 }));
        assert_eq!(decode(addi(20, 0, 5)), Some(Addi { rd: 20, rs1: 0, imm: 5 }));
        assert_eq!(decode(add(11, 11, 10)), Some(Add { rd: 11, rs1: 11, rs2: 10 }));
        assert_eq!(decode(lw(11, 124)), Some(Lw { rd: 7, rs1: 11, imm: 124 }));
        assert_eq!(decode(sw(11, 124)), Some(Sw { rs1: 11, rs2: 5, imm: 124 }));
        assert_eq!(decode(sb(12, 1)), Some(Sb { rs1: 12, rs2: 5, imm: 1 }));
        assert_eq!(decode(bne(5, 13, 44)), Some(Bne { rs1: 5, rs2: 13, imm: 44 }));
        assert_eq!(decode(binit(10)), Some(Binit { rs1: 10, imm: 0 }));
        assert_eq!(decode(wamo(ADD, 0)), Some(WamoAdd { rd: 0, rs1: 10, rs2: 5 }));
        assert_eq!(decode(wamo(OR, 7)), Some(WamoOr { rd: 7, rs1: 10, rs2: 5 }));
        assert_eq!(decode(sig(5)[1]), Some(Sig { rs1: 20 }));
        assert_eq!(decode(wait(5, 1)[2]), Some(Wait { rs1: 20, rs2: 21 }));
    }

    #[test]
    fn a_load_races_with_an_unordered_store_and_changes_nothing() {
        let (machine, pcs) = machine_of(&[&[sw(WORDS, 0)], &[lw(WORDS, 0)]]);
        let (outcome, end) = run(&machine, &[0, 1]);
        let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0], word: SCRATCHPAD_BASE };
        assert_eq!(outcome, race(1, pcs[1], Some(0), with));
        assert_eq!(end.warp(1).active_path().pc(), pcs[1]);
        assert_eq!(end.warp(1).thread(0).xreg(7), None);
    }

    #[test]
    fn two_unordered_stores_race_whichever_comes_first() {
        let (machine, pcs) = machine_of(&[&[sw(WORDS, 0)], &[sw(WORDS, 0)]]);
        for (order, first, second) in [(&[0, 1], 0, 1), (&[1, 0], 1, 0)] {
            let (outcome, end) = run(&machine, order);
            let with = Earlier { warp_id: first, threads: 1, pc: pcs[first], word: SCRATCHPAD_BASE };
            assert_eq!(outcome, race(second, pcs[second], Some(0), with));
            assert_eq!(end.load_word(SCRATCHPAD_BASE), Some(first as u32));
        }
    }

    #[test]
    fn a_store_races_with_the_latest_unordered_read() {
        // Warps 1 and 2 read what warp 0 wrote before its sig, and warp 0 then
        // writes it again without waiting for them.
        let [s0, s1] = sig(5);
        let [w0, w1, w2] = wait(5, 1);
        let reader = [w0, w1, w2, lw(WORDS, 0), lw(WORDS, 0)];
        let (machine, pcs) = machine_of(&[&[sw(WORDS, 0), s0, s1, sw(WORDS, 0)], &reader, &reader]);
        for (order, latest) in [(&[1, 2, 0], 2), (&[2, 1, 0], 1)] {
            // The later of its two loads.
            let with = Earlier { warp_id: latest, threads: 1, pc: pcs[latest] + 16, word: SCRATCHPAD_BASE };
            assert_eq!(run(&machine, order).0, race(0, pcs[0] + 12, Some(0), with));
        }
        // Run first, the store is what the reads race with.
        let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0] + 12, word: SCRATCHPAD_BASE };
        assert_eq!(run(&machine, &[0, 1, 2]).0, race(1, pcs[1] + 12, Some(0), with));
    }

    #[test]
    fn two_reads_do_not_race() {
        let [s0, s1] = sig(5);
        let [w0, w1, w2] = wait(5, 1);
        let reader = [w0, w1, w2, lw(WORDS, 0)];
        let (machine, _) = machine_of(&[&[sw(WORDS, 0), s0, s1, lw(WORDS, 0)], &reader, &reader]);
        for order in [&[0, 1, 2], &[1, 2, 0], &[2, 0, 1]] {
            assert_eq!(run(&machine, order).0, Outcome::AllWdone);
        }
    }

    #[test]
    fn different_bytes_of_one_word_race() {
        let (machine, pcs) = machine_of(&[&[sb(WORDS, 0)], &[sb(WORDS, 1)]]);
        let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0], word: SCRATCHPAD_BASE };
        assert_eq!(run(&machine, &[0, 1]).0, race(1, pcs[1], Some(0), with));
    }

    #[test]
    fn a_with_line_names_every_thread_that_touches_the_word() {
        // One byte per thread, so threads 0 to 3 share the first word.
        let (machine, pcs) = machine_of(&[&[sb(BYTES, 0)], &[sb(BYTES, 0)]]);
        let with = Earlier { warp_id: 0, threads: 0b1111, pc: pcs[0], word: SCRATCHPAD_BASE };
        assert_eq!(run(&machine, &[0, 1]).0, race(1, pcs[1], Some(0), with));
    }

    #[test]
    fn the_culprit_is_the_first_thread_that_races() {
        // Warp 0 writes from the word of warp 1's last thread on.
        let last = THREADS_PER_WARP - 1;
        let offset = 4 * last as u32;
        let (machine, pcs) = machine_of(&[&[sw(WORDS, offset)], &[sw(WORDS, 0)]]);
        let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0], word: SCRATCHPAD_BASE + offset };
        assert_eq!(run(&machine, &[0, 1]).0, race(1, pcs[1], Some(last), with));
    }

    #[test]
    fn a_binit_that_races_has_no_culprit() {
        let (machine, pcs) = machine_of(&[&[sw(WORDS, 0)], &[binit(10)]]);
        let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0], word: SCRATCHPAD_BASE };
        assert_eq!(run(&machine, &[0, 1]).0, race(1, pcs[1], None, with));
        // Only the second word of the pair is shared.
        let (machine, pcs) = machine_of(&[&[sw(WORDS, 4)], &[binit(10)]]);
        let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0], word: SCRATCHPAD_BASE + 4 };
        assert_eq!(run(&machine, &[0, 1]).0, race(1, pcs[1], None, with));
    }

    #[test]
    fn a_wait_orders_what_came_before_the_sig() {
        let [s0, s1] = sig(5);
        let [w0, w1, w2] = wait(5, 1);
        let (machine, _) = machine_of(&[&[sw(WORDS, 0), s0, s1], &[w0, w1, w2, lw(WORDS, 0), sw(WORDS, 0)]]);
        // The wait comes after the sig, and then before it.
        for order in [&[0, 1], &[1, 0]] {
            let (outcome, end) = run(&machine, order);
            assert_eq!(outcome, Outcome::AllWdone);
            assert_eq!(end.warp(1).thread(0).xreg(7), Some(0));
        }
    }

    #[test]
    fn a_wait_orders_only_the_sigs_up_to_its_target() {
        let [s0, s1] = sig(5);
        for (target, covered) in [(0, false), (1, false), (2, true)] {
            let [w0, w1, w2] = wait(5, target);
            let (machine, pcs) = machine_of(&[&[s0, s1, sw(WORDS, 0), s0, s1], &[w0, w1, w2, lw(WORDS, 0)]]);
            let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0] + 8, word: SCRATCHPAD_BASE };
            let expected = if covered { Outcome::AllWdone } else { race(1, pcs[1] + 12, Some(0), with) };
            assert_eq!(run(&machine, &[0, 1]).0, expected, "target {target}");
        }
    }

    #[test]
    fn order_passes_through_a_warp_in_between() {
        let [s0, s1] = sig(5);
        let [w0, w1, w2] = wait(5, 1);
        let [t0, t1] = sig(6);
        let [v0, v1, v2] = wait(6, 1);
        let (machine, _) =
            machine_of(&[&[sw(WORDS, 0), s0, s1], &[w0, w1, w2, t0, t1], &[v0, v1, v2, sw(WORDS, 0)]]);
        for order in [&[0, 1, 2], &[2, 1, 0]] {
            assert_eq!(run(&machine, order).0, Outcome::AllWdone);
        }
    }

    // Atomic accesses (spec/RACES.md §2). Warp 0 writes the word and sends
    // signal 5; the others wait for it, so the word is written and that write
    // is before what they do.
    const T: u32 = THREADS_PER_WARP as u32;

    fn after_the_first_write(programs: &[&[u32]]) -> (Machine, Vec<u32>) {
        let [s0, s1] = sig(5);
        let [w0, w1, w2] = wait(5, 1);
        let mut all = vec![[&[sw(WORDS, 0), s0, s1], programs[0]].concat()];
        all.extend(programs[1..].iter().map(|p| [&[w0, w1, w2], *p].concat()));
        let (machine, mut pcs) = machine_of(&all.iter().map(Vec::as_slice).collect::<Vec<_>>());
        for pc in &mut pcs {
            *pc += 12;
        }
        (machine, pcs)
    }

    #[test]
    fn atomics_of_one_operation_that_discard_the_old_value_do_not_race() {
        let (machine, _) = after_the_first_write(&[&[], &[wamo(ADD, 0)], &[wamo(ADD, 0)]]);
        for order in [&[0, 1, 2], &[0, 2, 1]] {
            let (outcome, end) = run(&machine, order);
            assert_eq!(outcome, Outcome::AllWdone);
            assert_eq!(end.load_word(SCRATCHPAD_BASE), Some(3 * T));
        }
    }

    #[test]
    fn an_atomic_that_returns_the_old_value_races() {
        let (machine, pcs) = after_the_first_write(&[&[], &[wamo(ADD, 0)], &[wamo(ADD, 7)]]);
        for (order, first, second) in [(&[0, 1, 2], 1, 2), (&[0, 2, 1], 2, 1)] {
            let with = Earlier { warp_id: first, threads: ALL_THREADS, pc: pcs[first], word: SCRATCHPAD_BASE };
            assert_eq!(run(&machine, order).0, race(second, pcs[second], None, with));
        }
    }

    #[test]
    fn atomics_of_different_operations_race() {
        let (machine, pcs) = after_the_first_write(&[&[], &[wamo(ADD, 0)], &[wamo(OR, 0)]]);
        for (order, first, second) in [(&[0, 1, 2], 1, 2), (&[0, 2, 1], 2, 1)] {
            let with = Earlier { warp_id: first, threads: ALL_THREADS, pc: pcs[first], word: SCRATCHPAD_BASE };
            assert_eq!(run(&machine, order).0, race(second, pcs[second], None, with));
        }
    }

    #[test]
    fn an_atomic_races_with_an_unordered_load_or_store() {
        for other in [lw(WORDS, 0), sw(WORDS, 0)] {
            let (machine, pcs) = after_the_first_write(&[&[], &[wamo(ADD, 0)], &[other]]);
            let with = Earlier { warp_id: 1, threads: ALL_THREADS, pc: pcs[1], word: SCRATCHPAD_BASE };
            assert_eq!(run(&machine, &[0, 1, 2]).0, race(2, pcs[2], Some(0), with), "{other:08x}");
            let with = Earlier { warp_id: 2, threads: 1, pc: pcs[2], word: SCRATCHPAD_BASE };
            assert_eq!(run(&machine, &[0, 2, 1]).0, race(1, pcs[1], None, with), "{other:08x}");
        }
    }

    #[test]
    fn a_reduction_is_read_after_a_wait_for_every_warp() {
        let [t0, t1] = sig(6);
        let adder = [wamo(ADD, 0), t0, t1];
        for (target, covered) in [(2, true), (1, false)] {
            let [v0, v1, v2] = wait(6, target);
            let (machine, pcs) = after_the_first_write(&[&[v0, v1, v2, lw(WORDS, 0)], &adder, &adder]);
            // The load comes before warp 2's add, and then after it.
            for order in [&[0, 1, 2], &[1, 2, 0]] {
                let (outcome, end) = run(&machine, order);
                if covered {
                    assert_eq!(outcome, Outcome::AllWdone);
                    assert_eq!(end.warp(0).thread(0).xreg(7), Some(3 * T));
                } else if order[0] == 0 {
                    let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0] + 12, word: SCRATCHPAD_BASE };
                    assert_eq!(outcome, race(2, pcs[2], None, with));
                } else {
                    let with = Earlier { warp_id: 2, threads: ALL_THREADS, pc: pcs[2], word: SCRATCHPAD_BASE };
                    assert_eq!(outcome, race(0, pcs[0] + 12, Some(0), with));
                }
            }
        }
    }

    #[test]
    fn an_exempt_atomic_still_races_with_the_write_before_another() {
        // Warp 0 writes the word again; warp 1's add is after that write, and
        // warp 2's is not.
        let [s0, s1] = sig(5);
        let [w0, w1, w2] = wait(5, 2);
        let (machine, pcs) =
            after_the_first_write(&[&[sw(WORDS, 0), s0, s1], &[w0, w1, w2, wamo(ADD, 0)], &[wamo(ADD, 0)]]);
        let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0], word: SCRATCHPAD_BASE };
        assert_eq!(run(&machine, &[0, 1, 2]).0, race(2, pcs[2], None, with));
    }

    #[test]
    fn a_warp_s_earlier_exempt_atomic_of_another_operation_still_races() {
        // Warp 1 adds and then ors; warp 2's or is exempt against that or, but
        // not against the add.
        let (machine, pcs) = after_the_first_write(&[&[], &[wamo(ADD, 0), wamo(OR, 0)], &[wamo(OR, 0)]]);
        let with = Earlier { warp_id: 1, threads: ALL_THREADS, pc: pcs[1], word: SCRATCHPAD_BASE };
        assert_eq!(run(&machine, &[0, 1, 2]).0, race(2, pcs[2], None, with));
    }
}
