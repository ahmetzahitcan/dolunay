//! Finds races between warps (spec/RACES.md §4) and broken splits of signals
//! (§3.1) in the run the machine takes, with vector clocks (§5.2). The checker only watches the run: it is no part
//! of the machine's state, and the observation never shows it.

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
    /// Bit t for thread t: for a word, the threads whose access touches it;
    /// for a signal, every thread of the path.
    pub threads: u32,
    pub pc: u32,
    pub on: Shared,
}

/// What an illegal instruction and the earlier one are both on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shared {
    /// The word at this address.
    Word(u32),
    /// The signal with this ID.
    Signal(usize),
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

/// A `sig` or a `wait`, as a `with` line names it.
#[derive(Debug, Clone, Copy)]
struct Executed {
    warp_id: usize,
    threads: u32,
    pc: u32,
}

impl Executed {
    fn new(warp_id: usize, step: &Step) -> Self {
        Self { warp_id, threads: step.threads(), pc: step.pc() }
    }

    fn on(self, id: usize) -> Earlier {
        let Self { warp_id, threads, pc } = self;
        Earlier { warp_id, threads, pc, on: Shared::Signal(id) }
    }
}

#[derive(Debug, Clone)]
struct Sig {
    by: Executed,
    /// The clock of its warp at the `sig`.
    clock: Clock,
    /// The join of the clocks of this `sig` and every one before it on its
    /// signal.
    joined: Clock,
}

impl Sig {
    /// Whether the `sig` happens before what a warp does at `clock`.
    fn happens_before(&self, clock: &Clock) -> bool {
        self.clock[self.by.warp_id] <= clock[self.by.warp_id]
    }
}

/// What the checker remembers of one signal.
#[derive(Debug, Clone, Default)]
struct Signal {
    /// Every `sig` on it: the *j*-th is at *j* - 1.
    sigs: Vec<Sig>,
    /// By target, every split made so far, with the `wait` that a report of it
    /// names: the lowest-ID warp's latest (CONTRACT.md §4).
    splits: BTreeMap<usize, Executed>,
}

#[derive(Debug, Clone)]
pub struct RaceChecker {
    clocks: [Clock; WARPS_PER_MACHINE],
    signals: [Signal; SIGNALS_PER_MACHINE],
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
            signals: std::array::from_fn(|_| Signal::default()),
            waits: [None; WARPS_PER_MACHINE],
            words: vec![Word::default(); SCRATCHPAD_SIZE / 4].into_boxed_slice(),
            turns: 0,
        }
    }

    /// Checks `step`, the next of warp `warp_id`, against every instruction
    /// recorded so far. A race or a broken split is returned with the earlier
    /// instructions it is with, as CONTRACT.md §4 picks and orders them.
    pub fn check(&self, warp_id: usize, step: &Step) -> Result<(), (Violation, Vec<Earlier>)> {
        self.check_accesses(warp_id, step).map_err(|(violation, earlier)| (violation, vec![earlier]))?;
        let broken = |with: [Earlier; 2]| (Illegal::BrokenSplit.into(), with.to_vec());
        if let Some(id) = step.sig() {
            self.check_sig(warp_id, id).map_err(broken)?;
        }
        if let Some(target) = step.wait() {
            self.check_wait(target).map_err(broken)?;
        }
        Ok(())
    }

    /// Checks a `sig` on signal `id` against the splits made before it. The
    /// largest is enough: the `sig`s before any other are before it too.
    fn check_sig(&self, warp_id: usize, id: usize) -> Result<(), [Earlier; 2]> {
        let Signal { sigs, splits } = &self.signals[id];
        // This `sig` is number `sigs.len() + 1`.
        let Some((&target, wait)) = splits.range(..=sigs.len()).next_back() else { return Ok(()) };
        match sigs[..target].iter().find(|sig| !sig.happens_before(&self.clocks[warp_id])) {
            Some(sig) => Err([sig.by.on(id), wait.on(id)]),
            None => Ok(()),
        }
    }

    /// Checks the split a `wait` makes against the `sig`s already past it.
    fn check_wait(&self, SignalTarget { id, target }: SignalTarget) -> Result<(), [Earlier; 2]> {
        let Signal { sigs, splits } = &self.signals[id];
        let target = target as usize;
        // Every `sig` past a split made before was checked when it came.
        if target >= sigs.len() || splits.contains_key(&target) {
            return Ok(());
        }
        let (before, after) = sigs.split_at(target);
        for later in after {
            if let Some(sig) = before.iter().find(|sig| !sig.happens_before(&later.clock)) {
                return Err([sig.by.on(id), later.by.on(id)]);
            }
        }
        Ok(())
    }

    fn check_accesses(&self, warp_id: usize, step: &Step) -> Result<(), (Violation, Earlier)> {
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
                return Err((violation, Earlier { warp_id, threads, pc, on: Shared::Word(word) }));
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
            self.record_sig(id, Executed::new(warp_id, step));
        }
        if let Some(target) = step.wait() {
            self.record_wait(target, Executed::new(warp_id, step));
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
    fn record_sig(&mut self, id: usize, by: Executed) {
        let sigs = &mut self.signals[id].sigs;
        let clock = self.clocks[by.warp_id];
        let mut joined = clock;
        if let Some(last) = sigs.last() {
            join(&mut joined, &last.joined);
        }
        sigs.push(Sig { by, clock, joined });
        // What the warp does from here on is after the `sig`.
        self.clocks[by.warp_id][by.warp_id] += 1;

        let ended = SignalTarget { id, target: sigs.len() as u32 };
        for (clock, wait) in self.clocks.iter_mut().zip(&mut self.waits) {
            if *wait == Some(ended) {
                join(clock, &joined);
                *wait = None;
            }
        }
    }

    fn record_wait(&mut self, target: SignalTarget, by: Executed) {
        let Signal { sigs, splits } = &mut self.signals[target.id];
        let count = target.target as usize;
        // A target of zero waits for no `sig`, and splits nothing.
        let Some(last) = count.checked_sub(1) else { return };
        if splits.get(&count).is_none_or(|named| by.warp_id <= named.warp_id) {
            splits.insert(count, by);
        }
        match sigs.get(last) {
            Some(sig) => join(&mut self.clocks[by.warp_id], &sig.joined),
            None => self.waits[by.warp_id] = Some(target),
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
        let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0], on: Shared::Word(SCRATCHPAD_BASE) };
        assert_eq!(outcome, race(1, pcs[1], Some(0), with));
        assert_eq!(end.warp(1).active_path().pc(), pcs[1]);
        assert_eq!(end.warp(1).thread(0).xreg(7), None);
    }

    #[test]
    fn two_unordered_stores_race_whichever_comes_first() {
        let (machine, pcs) = machine_of(&[&[sw(WORDS, 0)], &[sw(WORDS, 0)]]);
        for (order, first, second) in [(&[0, 1], 0, 1), (&[1, 0], 1, 0)] {
            let (outcome, end) = run(&machine, order);
            let with = Earlier { warp_id: first, threads: 1, pc: pcs[first], on: Shared::Word(SCRATCHPAD_BASE) };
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
            let with = Earlier { warp_id: latest, threads: 1, pc: pcs[latest] + 16, on: Shared::Word(SCRATCHPAD_BASE) };
            assert_eq!(run(&machine, order).0, race(0, pcs[0] + 12, Some(0), with));
        }
        // Run first, the store is what the reads race with.
        let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0] + 12, on: Shared::Word(SCRATCHPAD_BASE) };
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
        let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0], on: Shared::Word(SCRATCHPAD_BASE) };
        assert_eq!(run(&machine, &[0, 1]).0, race(1, pcs[1], Some(0), with));
    }

    #[test]
    fn a_with_line_names_every_thread_that_touches_the_word() {
        // One byte per thread, so threads 0 to 3 share the first word.
        let (machine, pcs) = machine_of(&[&[sb(BYTES, 0)], &[sb(BYTES, 0)]]);
        let with = Earlier { warp_id: 0, threads: 0b1111, pc: pcs[0], on: Shared::Word(SCRATCHPAD_BASE) };
        assert_eq!(run(&machine, &[0, 1]).0, race(1, pcs[1], Some(0), with));
    }

    #[test]
    fn the_culprit_is_the_first_thread_that_races() {
        // Warp 0 writes from the word of warp 1's last thread on.
        let last = THREADS_PER_WARP - 1;
        let offset = 4 * last as u32;
        let (machine, pcs) = machine_of(&[&[sw(WORDS, offset)], &[sw(WORDS, 0)]]);
        let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0], on: Shared::Word(SCRATCHPAD_BASE + offset) };
        assert_eq!(run(&machine, &[0, 1]).0, race(1, pcs[1], Some(last), with));
    }

    #[test]
    fn a_binit_that_races_has_no_culprit() {
        let (machine, pcs) = machine_of(&[&[sw(WORDS, 0)], &[binit(10)]]);
        let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0], on: Shared::Word(SCRATCHPAD_BASE) };
        assert_eq!(run(&machine, &[0, 1]).0, race(1, pcs[1], None, with));
        // Only the second word of the pair is shared.
        let (machine, pcs) = machine_of(&[&[sw(WORDS, 4)], &[binit(10)]]);
        let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0], on: Shared::Word(SCRATCHPAD_BASE + 4) };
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
            let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0] + 8, on: Shared::Word(SCRATCHPAD_BASE) };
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
            let with = Earlier { warp_id: first, threads: ALL_THREADS, pc: pcs[first], on: Shared::Word(SCRATCHPAD_BASE) };
            assert_eq!(run(&machine, order).0, race(second, pcs[second], None, with));
        }
    }

    #[test]
    fn atomics_of_different_operations_race() {
        let (machine, pcs) = after_the_first_write(&[&[], &[wamo(ADD, 0)], &[wamo(OR, 0)]]);
        for (order, first, second) in [(&[0, 1, 2], 1, 2), (&[0, 2, 1], 2, 1)] {
            let with = Earlier { warp_id: first, threads: ALL_THREADS, pc: pcs[first], on: Shared::Word(SCRATCHPAD_BASE) };
            assert_eq!(run(&machine, order).0, race(second, pcs[second], None, with));
        }
    }

    #[test]
    fn an_atomic_races_with_an_unordered_load_or_store() {
        for other in [lw(WORDS, 0), sw(WORDS, 0)] {
            let (machine, pcs) = after_the_first_write(&[&[], &[wamo(ADD, 0)], &[other]]);
            let with = Earlier { warp_id: 1, threads: ALL_THREADS, pc: pcs[1], on: Shared::Word(SCRATCHPAD_BASE) };
            assert_eq!(run(&machine, &[0, 1, 2]).0, race(2, pcs[2], Some(0), with), "{other:08x}");
            let with = Earlier { warp_id: 2, threads: 1, pc: pcs[2], on: Shared::Word(SCRATCHPAD_BASE) };
            assert_eq!(run(&machine, &[0, 2, 1]).0, race(1, pcs[1], None, with), "{other:08x}");
        }
    }

    #[test]
    fn a_reduction_is_read_after_a_wait_for_every_warp() {
        // Each adder has a signal of its own, so that a reader that waits for
        // one of them only races, and splits nothing.
        let adder = |id| [&[wamo(ADD, 0)][..], &sig(id)].concat();
        for covered in [true, false] {
            let waits = if covered { [wait(6, 1), wait(7, 1)].concat() } else { wait(6, 1).to_vec() };
            let load = 4 * waits.len() as u32;
            let reader = [&waits[..], &[lw(WORDS, 0)]].concat();
            let (machine, pcs) = after_the_first_write(&[&reader, &adder(6), &adder(7)]);
            // The load comes before warp 2's add if it does not wait for it,
            // and then after it.
            for order in [&[0, 1, 2], &[1, 2, 0]] {
                let (outcome, end) = run(&machine, order);
                if covered {
                    assert_eq!(outcome, Outcome::AllWdone);
                    assert_eq!(end.warp(0).thread(0).xreg(7), Some(3 * T));
                } else if order[0] == 0 {
                    let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0] + load, on: Shared::Word(SCRATCHPAD_BASE) };
                    assert_eq!(outcome, race(2, pcs[2], None, with));
                } else {
                    let with = Earlier { warp_id: 2, threads: ALL_THREADS, pc: pcs[2], on: Shared::Word(SCRATCHPAD_BASE) };
                    assert_eq!(outcome, race(0, pcs[0] + load, Some(0), with));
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
        let with = Earlier { warp_id: 0, threads: 1, pc: pcs[0], on: Shared::Word(SCRATCHPAD_BASE) };
        assert_eq!(run(&machine, &[0, 1, 2]).0, race(2, pcs[2], None, with));
    }

    #[test]
    fn a_warp_s_earlier_exempt_atomic_of_another_operation_still_races() {
        // Warp 1 adds and then ors; warp 2's or is exempt against that or, but
        // not against the add.
        let (machine, pcs) = after_the_first_write(&[&[], &[wamo(ADD, 0), wamo(OR, 0)], &[wamo(OR, 0)]]);
        let with = Earlier { warp_id: 1, threads: ALL_THREADS, pc: pcs[1], on: Shared::Word(SCRATCHPAD_BASE) };
        assert_eq!(run(&machine, &[0, 1, 2]).0, race(2, pcs[2], None, with));
    }

    // Splits (spec/RACES.md §3.1).

    /// Signal 5's `sig` or `wait` at `pc` of warp `warp_id`, on a `with` line.
    fn on_5(warp_id: usize, pc: u32) -> Earlier {
        Earlier { warp_id, threads: ALL_THREADS, pc, on: Shared::Signal(5) }
    }

    fn broken_split(warp_id: usize, pc: u32, with: [Earlier; 2]) -> Outcome {
        let violation = Violation { rule: Illegal::BrokenSplit, culprit: None };
        Outcome::Illegal { warp_id, threads: ALL_THREADS, pc, violation, with: with.to_vec() }
    }

    // Where `sig` and `wait` are in the words their helpers give.
    const SIG: u32 = 4;
    const WAIT: u32 = 8;

    #[test]
    fn a_wait_that_splits_unordered_sigs_is_illegal() {
        let (machine, pcs) = machine_of(&[&sig(5), &sig(5), &wait(5, 1)]);
        let sig_0 = on_5(0, pcs[0] + SIG);
        let sig_1 = on_5(1, pcs[1] + SIG);
        let wait_2 = on_5(2, pcs[2] + WAIT);
        // Both sigs come before the wait, which is refused.
        assert_eq!(run(&machine, &[0, 1, 2]).0, broken_split(2, wait_2.pc, [sig_0, sig_1]));
        assert_eq!(run(&machine, &[1, 0, 2]).0, broken_split(2, wait_2.pc, [sig_1, sig_0]));
        // The wait comes before the second sig, or before both: that sig is
        // refused, and does not count.
        for order in [&[0, 2, 1], &[2, 0, 1]] {
            let (outcome, end) = run(&machine, order);
            assert_eq!(outcome, broken_split(1, sig_1.pc, [sig_0, wait_2]));
            assert_eq!(end.signal_count(5), 1);
        }
    }

    #[test]
    fn unordered_sigs_on_one_side_of_every_split_are_legal() {
        // A target of zero splits nothing.
        for target in [0, 2] {
            let (machine, _) = machine_of(&[&sig(5), &sig(5), &wait(5, target)]);
            for order in [&[0, 1, 2], &[0, 2, 1], &[2, 1, 0]] {
                assert_eq!(run(&machine, order).0, Outcome::AllWdone, "target {target}");
            }
        }
    }

    #[test]
    fn a_barrier_over_warps_built_from_signals_is_legal() {
        // spec/RACES.md §6, for three warps and two rounds.
        let warp = [&sig(5)[..], &wait(5, 3), &sig(5), &wait(5, 6)].concat();
        let (machine, _) = machine_of(&[&warp, &warp, &warp]);
        for order in [&[0, 1, 2], &[2, 1, 0], &[1, 2, 0]] {
            assert_eq!(run(&machine, order).0, Outcome::AllWdone);
        }
    }

    #[test]
    fn another_signal_can_order_the_sigs_of_a_split() {
        // Warp 1's sig 5 is after warp 0's only if warp 0 sends 6 after it.
        let warp_1 = [&wait(6, 1)[..], &sig(5)].concat();
        for (warp_0, ordered) in [([sig(5), sig(6)].concat(), true), ([sig(6), sig(5)].concat(), false)] {
            let (machine, pcs) = machine_of(&[&warp_0, &warp_1, &wait(5, 1)]);
            let expected = if ordered {
                Outcome::AllWdone
            } else {
                broken_split(2, pcs[2] + WAIT, [on_5(0, pcs[0] + 8 + SIG), on_5(1, pcs[1] + 12 + SIG)])
            };
            assert_eq!(run(&machine, &[0, 1, 2]).0, expected);
        }
    }

    #[test]
    fn a_broken_split_names_the_first_sig_that_is_not_before() {
        // Warp 3's sig is after warp 0's, the first, but not warp 1's.
        let (machine, pcs) =
            machine_of(&[&[sig(5), sig(6)].concat(), &sig(5), &wait(5, 2), &[&wait(6, 1)[..], &sig(5)].concat()]);
        let sig_1 = on_5(1, pcs[1] + SIG);
        let wait_2 = on_5(2, pcs[2] + WAIT);
        let sig_3 = on_5(3, pcs[3] + 12 + SIG);
        assert_eq!(run(&machine, &[0, 1, 3, 2]).0, broken_split(2, wait_2.pc, [sig_1, sig_3]));
        assert_eq!(run(&machine, &[0, 1, 2, 3]).0, broken_split(3, sig_3.pc, [sig_1, wait_2]));
    }

    #[test]
    fn a_refused_sig_names_the_wait_of_the_largest_split() {
        let (machine, pcs) = machine_of(&[&[sig(5), sig(5)].concat(), &wait(5, 1), &wait(5, 2), &sig(5)]);
        let with = [on_5(0, pcs[0] + SIG), on_5(2, pcs[2] + WAIT)];
        for order in [&[0, 1, 2, 3], &[0, 2, 1, 3]] {
            assert_eq!(run(&machine, order).0, broken_split(3, pcs[3] + SIG, with));
        }
    }

    #[test]
    fn of_equal_splits_the_lowest_warp_s_latest_wait_is_named() {
        let twice = [wait(5, 1), wait(5, 1)].concat();
        let (machine, pcs) = machine_of(&[&sig(5), &twice, &twice, &sig(5)]);
        let with = [on_5(0, pcs[0] + SIG), on_5(1, pcs[1] + 12 + WAIT)];
        for order in [&[0, 1, 2, 3], &[0, 2, 1, 3]] {
            assert_eq!(run(&machine, order).0, broken_split(3, pcs[3] + SIG, with));
        }
    }
}
