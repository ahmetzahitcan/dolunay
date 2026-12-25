use std::array;

use crate::{
    address_space::AddressSpace, geometry::WARPS_PER_MACHINE, illegal::{Illegal, Violation}, inspector::Inspector,
    main_memory::MainMemory, races::{Earlier, RaceChecker}, schedule::Schedule, signals::Signals, transfers::Transfers,
    warp::{thread_mask, Step, Warp},
};

#[derive(Debug, Clone)]
pub struct Machine {
    warps: [Warp; WARPS_PER_MACHINE],
    address_space: AddressSpace,
    main_memory: MainMemory,
    /// The count of each signal (spec/RACES.md §3.1).
    signals: Signals,
    /// How many transfers each warp has issued (spec/MEMORY.md §3.2).
    transfers: Transfers,
    /// How many more instructions each warp may execute, by warp ID
    /// (spec/RACES.md §5.4).
    budgets: [u64; WARPS_PER_MACHINE],
    /// Watches the run for races; not part of the machine's state.
    races: RaceChecker,
}

/// How a run ended (CONTRACT.md §1, guarantee 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Every warp has executed `wdone`.
    AllWdone,
    /// Every warp that has not executed `wdone` has run out of its budget.
    Timeout,
    /// The active path of warp `warp_id`, whose threads are the mask `threads`
    /// (bit t for thread t), commits `violation` by the instruction at `pc`
    /// (CONTRACT.md §4). `with` names the earlier instructions it breaks the
    /// rule together with, and is empty but for the rules between warps.
    Illegal { warp_id: usize, threads: u32, pc: u32, violation: Violation, with: Vec<Earlier> },
}

// Constructors
impl Machine {
    /// `budget` is how many instructions each warp may execute, counted for
    /// each warp on its own (spec/RACES.md §5.4). An instruction of the active
    /// path counts once, however many threads execute it.
    pub fn new(address_space: AddressSpace, budget: u64) -> Self {
        Self {
            warps: array::from_fn(Warp::new),
            address_space,
            main_memory: MainMemory::default(),
            signals: Signals::new(),
            transfers: Transfers::default(),
            budgets: [budget; WARPS_PER_MACHINE],
            races: RaceChecker::new(),
        }
    }

    /// This machine with `input`, the run's input, in main memory from address
    /// 0. Without one, no byte of main memory has a value (spec/MEMORY.md §2,
    /// "Initial contents").
    ///
    /// Panics: if `input` is not whole words, or is larger than main memory.
    pub fn with_input(self, input: &[u8]) -> Self {
        Self { main_memory: MainMemory::new(input), ..self }
    }
}

// Access methods. Crate-private: outside the crate, a machine is read only
// through an `Inspector`.
impl Machine {
    pub(crate) fn warp(&self, warp_id: usize) -> &Warp {
        assert!(warp_id < WARPS_PER_MACHINE, "Invalid warp ID!");
        &self.warps[warp_id]
    }

    pub(crate) fn address_space(&self) -> &AddressSpace {
        &self.address_space
    }

    pub(crate) fn main_memory(&self) -> &MainMemory {
        &self.main_memory
    }

    pub(crate) fn signals(&self) -> &Signals {
        &self.signals
    }

    /// Tests use it to give threads different state; the machine has no
    /// per-thread input yet.
    #[cfg(test)]
    pub(crate) fn warp_mut(&mut self, warp_id: usize) -> &mut Warp {
        assert!(warp_id < WARPS_PER_MACHINE, "Invalid warp ID!");
        &mut self.warps[warp_id]
    }
}

// Execution
impl Machine {
    /// Runs until the run ends, each turn one instruction of the warp
    /// `schedule` picks, and returns how it ended with the state it ended in.
    /// Every turn spends some warp's budget, so it ends under any schedule.
    ///
    /// Panics: if `schedule` picks a warp that cannot run.
    pub fn run(self, schedule: &mut impl Schedule) -> (Outcome, Inspector) {
        self.run_turns(schedule, Self::turn)
    }

    /// Runs as [`Machine::run`] does, and shows `watch` each instruction
    /// before its turn, with its warp's ID: the one that ends the run too,
    /// unless evaluating it is what finds it illegal.
    #[cfg(test)]
    pub(crate) fn run_watched(
        self, schedule: &mut impl Schedule, mut watch: impl FnMut(usize, &Step),
    ) -> (Outcome, Inspector) {
        self.run_turns(schedule, |machine, warp_id| {
            if let Ok(step) = machine.eval_warp(warp_id) {
                watch(warp_id, &step);
            }
            machine.turn(warp_id)
        })
    }

    /// Runs as [`Machine::run`] does, and shows `record` each instruction once
    /// it is executed, with its warp as it is then. An illegal instruction is
    /// refused, not executed.
    pub(crate) fn run_recorded(
        self, schedule: &mut impl Schedule, mut record: impl FnMut(&Step, &Warp),
    ) -> (Outcome, Inspector) {
        self.run_turns(schedule, |machine, warp_id| {
            let step = machine.eval(warp_id)?;
            machine.commit(warp_id, step.clone());
            record(&step, &machine.warps[warp_id]);
            Ok(())
        })
    }

    fn run_turns(
        mut self, schedule: &mut impl Schedule, mut turn: impl FnMut(&mut Self, usize) -> Result<(), Outcome>,
    ) -> (Outcome, Inspector) {
        let outcome = loop {
            let runnable = self.runnable();
            if runnable.is_empty() {
                break if self.warps.iter().all(Warp::is_done) { Outcome::AllWdone } else { Outcome::Timeout };
            }
            let warp_id = schedule.next(&runnable);
            assert!(runnable.contains(&warp_id), "the schedule picked warp {warp_id}, which cannot run");
            if let Err(illegal) = turn(&mut self, warp_id) {
                break illegal;
            }
        };
        (outcome, Inspector::new(self))
    }

    /// The IDs of the warps that can take a turn, ascending: those that have
    /// not executed `wdone`, do not wait, and have not run out of their
    /// budget.
    fn runnable(&self) -> Vec<usize> {
        let can_run = |warp: &Warp| !warp.is_done() && !warp.is_waiting(&self.signals);
        (0..WARPS_PER_MACHINE).filter(|&wid| can_run(&self.warps[wid]) && self.budgets[wid] > 0).collect()
    }

    /// Whether `step`, of warp `warp_id`, is a `wait` or a `wdone` after which
    /// every warp that has not executed `wdone` waits. No warp could then
    /// send the `sig` any of them waits for, so the instruction is illegal
    /// (spec/RACES.md §5.3). A warp out of its budget does not wait: it might
    /// still have sent one, and the run ends as `timeout`.
    fn deadlocks(&self, warp_id: usize, step: &Step) -> bool {
        let mut others = self.warps.iter().filter(|w| w.warp_id != warp_id && !w.is_done());
        if step.starts_wait() {
            others.all(|w| w.is_waiting(&self.signals))
        } else if step.finishes() {
            // With no warp left, the run ends as `all-wdone`.
            let mut any = false;
            others.all(|w| {
                any = true;
                w.is_waiting(&self.signals)
            }) && any
        } else {
            false
        }
    }

    /// Executes one instruction of warp `warp_id`. An illegal one changes
    /// nothing, and is returned as the `Outcome::Illegal` that ends the run.
    fn turn(&mut self, warp_id: usize) -> Result<(), Outcome> {
        let step = self.eval(warp_id)?;
        self.commit(warp_id, step);
        Ok(())
    }

    /// Computes what the next instruction of warp `warp_id` does, without
    /// changing anything.
    fn eval(&self, warp_id: usize) -> Result<Step, Outcome> {
        let warp = &self.warps[warp_id];
        let illegal = |violation, with| {
            let path = warp.active_path();
            Outcome::Illegal { warp_id, threads: thread_mask(path), pc: path.pc(), violation, with }
        };
        let step = self.eval_warp(warp_id).map_err(|violation| illegal(violation, vec![]))?;
        if self.deadlocks(warp_id, &step) {
            return Err(illegal(Illegal::EveryWarpWaiting.into(), vec![]));
        }
        self.races.check(warp_id, &step).map_err(|(violation, with)| illegal(violation, with))?;
        Ok(step)
    }

    /// Computes what the next instruction of warp `warp_id` does, as far as the
    /// warp itself can judge it: without the rules between warps.
    fn eval_warp(&self, warp_id: usize) -> Result<Step, Violation> {
        self.warps[warp_id].eval(&self.address_space, &self.main_memory, &self.signals, &self.transfers)
    }

    /// Applies `step`, which [`Machine::eval`] must have computed for warp
    /// `warp_id` from the machine as it is now.
    fn commit(&mut self, warp_id: usize, step: Step) {
        self.races.record(warp_id, &step);
        self.warps[warp_id].commit(
            step, &mut self.address_space, &mut self.main_memory, &mut self.signals, &mut self.transfers,
        );
        self.budgets[warp_id] -= 1;
    }

    /// Gives every warp that can run one turn, in order of ID, and stops at
    /// the first illegal instruction. For tests that look at a machine before
    /// its run ends.
    #[cfg(test)]
    pub(crate) fn step_all(&mut self) -> Result<(), Outcome> {
        self.runnable().into_iter().try_for_each(|wid| self.turn(wid))
    }

    /// Asserts that two machines are in the same state, whichever
    /// interleavings led there. What the race checker remembers depends on
    /// the interleaving and is not compared, so the two may still differ in
    /// which later instruction is a race.
    #[cfg(test)]
    #[track_caller]
    pub(crate) fn assert_same_state(&self, machine: &Self) {
        // Exhaustive, so that a new field must be classified here.
        let Self { warps, address_space, main_memory, signals, transfers, budgets, races: _ } = self;
        for (warp, other) in warps.iter().zip(&machine.warps) {
            let same = warp.without_a_wait_that_is_over(signals) == other.without_a_wait_that_is_over(&machine.signals);
            assert!(same, "warp {} differs", warp.warp_id);
        }
        assert!(*address_space == machine.address_space, "the address spaces differ");
        assert!(*main_memory == machine.main_memory, "the main memories differ");
        assert_eq!(*signals, machine.signals, "the signals differ");
        assert_eq!(*transfers, machine.transfers, "the transfers differ");
        assert_eq!(*budgets, machine.budgets, "the budgets differ");
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;
    use crate::address_space::{ROM_SIZE};
    use crate::geometry::SCRATCHPAD_BASE;
    use crate::control_unit::{decode, Csr, Instruction};
    use crate::geometry::THREADS_PER_WARP;
    use crate::illegal::Illegal;
    use crate::schedule::RoundRobin;

    // Every warp starts at INITIAL_PC and runs the same program, so a warp's
    // PC tells how many steps it has taken.
    const NOP: u32 = 0x00000013; // addi x0, x0, 0
    const WDONE: u32 = 0x0000000B; // spec/ISA.md §4
    const J_SELF: u32 = 0x0000006F; // jal x0, 0
    const CSRR_X5_XWARPID: u32 = 0xCC0022F3; // csrrs x5, xwarpid, x0
    const CSRR_X6_XTHRID: u32 = 0xCC102373; // csrrs x6, xthrid, x0
    const BNE_X5_X0_12: u32 = 0x00029663; // bne x5, x0, 12
    const BNE_X6_X0_8: u32 = 0x00031463; // bne x6, x0, 8

    /// Enough instructions for each warp in every test that ends otherwise.
    const BUDGET: u64 = 100;

    const ALL_THREADS: u32 = u32::MAX >> (32 - THREADS_PER_WARP);

    /// A ROM holding `words` from address 0.
    fn rom_of(words: &[u32]) -> AddressSpace {
        let mut rom = [0; ROM_SIZE];
        for (i, w) in words.iter().enumerate() {
            rom[4 * i..4 * i + 4].copy_from_slice(&w.to_le_bytes());
        }
        AddressSpace::new(Rc::new(rom))
    }

    fn pc_of(machine: &Machine, warp_id: usize) -> u32 {
        machine.warps[warp_id].active_path().pc()
    }

    #[test]
    fn step_all_steps_every_warp_once() {
        let mut machine = Machine::new(rom_of(&[NOP]), BUDGET);
        let addrs_before = machine.address_space.clone();
        machine.step_all().unwrap();

        for wid in 0..WARPS_PER_MACHINE {
            assert_eq!(pc_of(&machine, wid), 4, "warp {wid}");
        }
        assert_eq!(machine.address_space, addrs_before);
    }

    #[test]
    fn a_warp_that_has_executed_wdone_takes_no_more_turns() {
        // Warp 0 falls through to wdone; the others branch past it to NOPs.
        let mut machine = Machine::new(rom_of(&[CSRR_X5_XWARPID, BNE_X5_X0_12, WDONE, NOP, NOP, NOP, NOP]), BUDGET);

        for _ in 0..3 {
            machine.step_all().unwrap();
        }
        assert!(machine.warps[0].is_done());
        let warp_0 = machine.warps[0].clone();
        machine.step_all().unwrap();

        assert_eq!(machine.warps[0], warp_0);
        for wid in 1..WARPS_PER_MACHINE {
            assert!(!machine.warps[wid].is_done(), "warp {wid}");
            assert_eq!(pc_of(&machine, wid), 24, "warp {wid}");
        }
    }

    #[test]
    fn step_all_stops_at_an_illegal_step_and_names_its_warp() {
        // Every warp reads x5, which only the middle warp has not written.
        const MID: usize = WARPS_PER_MACHINE / 2;
        const ADDI_X7_X5_0: u32 = 0x00028393;
        assert_eq!(
            crate::control_unit::decode(ADDI_X7_X5_0),
            Some(crate::control_unit::Instruction::Addi { rd: 7, rs1: 5, imm: 0 })
        );
        let mut machine = Machine::new(rom_of(&[ADDI_X7_X5_0]), BUDGET);
        for (wid, warp) in machine.warps.iter_mut().enumerate() {
            if wid != MID {
                for t in warp.threads_mut() {
                    t.xregs.write(5, 1);
                }
            }
        }
        let addrs_before = machine.address_space.clone();
        let mid_before = machine.warps[MID].clone();

        assert_eq!(
            machine.step_all(),
            Err(Outcome::Illegal { warp_id: MID, threads: ALL_THREADS, pc: 0, violation: Illegal::UnwrittenRegister.with_culprit(0), with: vec![] })
        );
        // The warps before it took their turn; it changed nothing, and the
        // warps after it did not take theirs.
        for wid in 0..WARPS_PER_MACHINE {
            let expected_pc = if wid < MID { 4 } else { 0 };
            assert_eq!(pc_of(&machine, wid), expected_pc, "warp {wid}");
        }
        assert_eq!(machine.warps[MID], mid_before);
        assert_eq!(machine.address_space, addrs_before);
    }

    /// Always picks the lowest ID, so a warp runs until it can run no more.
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

    #[test]
    fn the_hand_encoded_words_are_what_they_say() {
        use Instruction::*;
        assert_eq!(decode(WDONE), Some(Wdone));
        assert_eq!(decode(J_SELF), Some(Jal { rd: 0, imm: 0 }));
        assert_eq!(decode(CSRR_X5_XWARPID), Some(Csrrs { rd: 5, rs1: 0, csr: Csr::XWARPID }));
        assert_eq!(decode(CSRR_X6_XTHRID), Some(Csrrs { rd: 6, rs1: 0, csr: Csr::XTHRID }));
        assert_eq!(decode(BNE_X5_X0_12), Some(Bne { rs1: 5, rs2: 0, imm: 12 }));
        assert_eq!(decode(BNE_X6_X0_8), Some(Bne { rs1: 6, rs2: 0, imm: 8 }));
        assert_eq!(decode(0), None);
    }

    #[test]
    fn a_run_ends_as_all_wdone_only_if_the_budget_covers_every_instruction() {
        for (budget, expected, pc) in [
            (0, Outcome::Timeout, 0),
            (2, Outcome::Timeout, 8),
            (3, Outcome::AllWdone, 12), // wdone spends the last of it
            (4, Outcome::AllWdone, 12),
        ] {
            let machine = Machine::new(rom_of(&[NOP, NOP, WDONE]), budget);
            let (outcome, end) = machine.run(&mut RoundRobin::new());
            assert_eq!(outcome, expected, "budget {budget}");
            for warp in end.warps() {
                assert_eq!(warp.active_path().pc(), pc, "budget {budget}, warp {}", warp.warp_id());
            }
        }
    }

    #[test]
    fn one_warp_out_of_budget_makes_the_run_a_timeout() {
        // Warp 0 spins; the others branch to wdone, and are not held up even
        // when warp 0 runs first.
        let machine = Machine::new(rom_of(&[CSRR_X5_XWARPID, BNE_X5_X0_12, J_SELF, NOP, WDONE]), BUDGET);
        let (outcome, end) = machine.run(&mut LowestFirst);
        let machine = end.close().unwrap();

        assert_eq!(outcome, Outcome::Timeout);
        for (wid, warp) in machine.warps.iter().enumerate() {
            assert_eq!(warp.is_done(), wid != 0, "warp {wid}");
        }
        assert_eq!(machine.budgets[0], 0);
    }

    #[test]
    fn illegal_wins_over_a_warp_already_out_of_budget() {
        // Warp 0 spins its whole budget away before warp 1 reaches a word that
        // decodes to nothing.
        let machine = Machine::new(rom_of(&[CSRR_X5_XWARPID, BNE_X5_X0_12, J_SELF, NOP, 0]), BUDGET);
        let (outcome, end) = machine.run(&mut LowestFirst);

        assert_eq!(
            outcome,
            Outcome::Illegal { warp_id: 1, threads: ALL_THREADS, pc: 16, violation: Illegal::IllegalInstruction.into(), with: vec![] }
        );
        assert_eq!(end.close().unwrap().budgets[0], 0);
    }

    #[test]
    fn an_illegal_instruction_names_its_path_and_changes_nothing() {
        // Thread 0 falls through to a wdone that is not the whole warp's.
        let machine = Machine::new(rom_of(&[CSRR_X6_XTHRID, BNE_X6_X0_8, WDONE, NOP]), BUDGET);
        let mut before = machine.clone();
        before.step_all().unwrap();
        before.step_all().unwrap();
        let (outcome, end) = machine.run(&mut RoundRobin::new());

        assert_eq!(outcome, Outcome::Illegal { warp_id: 0, threads: 1, pc: 8, violation: Illegal::PartialWdone.into(), with: vec![] });
        end.close().unwrap().assert_same_state(&before);
    }

    #[test]
    fn a_race_free_program_ends_the_same_under_every_schedule() {
        // Every thread of the machine stores its warp's ID to a word of its
        // own and loads it back.
        let slli = |rd: u32, rs1: u32, shamt: u32| shamt << 20 | rs1 << 15 | 1 << 12 | rd << 7 | 0x13;
        let add = |rd: u32, rs1: u32, rs2: u32| rs2 << 20 | rs1 << 15 | rd << 7 | 0x33;
        let words_shift = THREADS_PER_WARP.next_power_of_two().trailing_zeros() + 2;
        let machine = Machine::new(rom_of(&[
            CSRR_X5_XWARPID,
            CSRR_X6_XTHRID,
            slli(7, 5, words_shift),
            slli(8, 6, 2),
            add(7, 7, 8),
            SCRATCHPAD_BASE | 8 << 7 | 0x37, // lui x8, %hi(SCRATCHPAD_BASE)
            add(7, 7, 8),
            7 << 15 | 5 << 20 | 2 << 12 | 0x23, // sw x5, 0(x7)
            7 << 15 | 2 << 12 | 9 << 7 | 0x03, // lw x9, 0(x7)
            WDONE,
        ]), BUDGET);

        let (outcome, reference) = machine.clone().run(&mut RoundRobin::new());
        assert_eq!(outcome, Outcome::AllWdone);
        for warp in reference.warps() {
            for thread in warp.threads() {
                let at = (warp.warp_id(), thread.thread_id());
                assert_eq!(thread.xreg(9), Some(warp.warp_id() as u32), "{at:?}");
            }
        }
        let reference = reference.close().unwrap();
        for (outcome, end) in [machine.clone().run(&mut LowestFirst), machine.run(&mut HighestFirst)] {
            assert_eq!(outcome, Outcome::AllWdone);
            end.close().unwrap().assert_same_state(&reference);
        }
    }

    #[test]
    fn transfers_bring_the_input_in_and_take_the_output_out() {
        // Each warp gets a block of the input, a word per thread, and puts
        // another block, which its threads store first, after the input. It
        // uses neither block again, so it needs no wait (spec/MEMORY.md §3.4).
        use crate::test_code::{add, addi, dma_get, dma_put, sw, LUI_X10_SCRATCHPAD, SLLI_X11_X6_2};
        const BLOCK: u32 = 4 * THREADS_PER_WARP as u32;
        const WARPS: u32 = WARPS_PER_MACHINE as u32;
        assert!(BLOCK.is_power_of_two());
        let times_block = |rd: u32, rs1: u32| BLOCK.trailing_zeros() << 20 | rs1 << 15 | 1 << 12 | rd << 7 | 0x13; // slli
        let program = [
            CSRR_X5_XWARPID,
            CSRR_X6_XTHRID,
            LUI_X10_SCRATCHPAD,
            SLLI_X11_X6_2,
            addi(12, 0, BLOCK as i32),
            // Block w of both memories.
            times_block(13, 5),
            add(14, 10, 13),
            dma_get(15, 14, 13, 12),
            // Block w + WARPS of both. Each thread stores its word's offset in
            // the block w that the warp got.
            addi(16, 5, WARPS as i32),
            times_block(16, 16),
            add(17, 10, 16),
            add(18, 17, 11),
            add(19, 13, 11),
            sw(19, 18, 0),
            dma_put(20, 17, 16, 12),
            WDONE,
        ];
        let half = WARPS * BLOCK;
        let input = Vec::from_iter((0..half).step_by(4).flat_map(|address| (!address).to_le_bytes()));
        let machine = Machine::new(rom_of(&program), BUDGET).with_input(&input);

        let (outcome, reference) = machine.clone().run(&mut RoundRobin::new());
        assert_eq!(outcome, Outcome::AllWdone);
        let expected = |address: u32| if address < half { !address } else { address - half };
        assert!(reference.main_memory_words().eq((0..2 * half).step_by(4).map(|address| (address, expected(address)))));
        for address in (0..2 * half).step_by(4) {
            assert_eq!(reference.load_word(SCRATCHPAD_BASE + address), Some(expected(address)), "{address:#x}");
        }
        for warp in reference.warps() {
            // The two transfers of one warp have consecutive handles.
            let handles = [15, 20].map(|r| warp.thread(0).xreg(r).unwrap());
            assert_eq!(handles[1], handles[0] + 1, "warp {}", warp.warp_id());
        }
        let reference = reference.close().unwrap();
        for (outcome, end) in [machine.clone().run(&mut LowestFirst), machine.run(&mut HighestFirst)] {
            assert_eq!(outcome, Outcome::AllWdone);
            end.close().unwrap().assert_same_state(&reference);
        }
    }

    // Signals (spec/RACES.md §3.1). `x6` holds the ID and `x7` the target.
    const LI_X6_5: u32 = 0x00500313; // addi x6, x0, 5
    const LI_X7_1: u32 = 0x00100393; // addi x7, x0, 1
    const SIG_X6: u32 = 0x0003500B; // sig x6
    const WAIT_X6_X7: u32 = 0x0073105B; // wait x6, x7

    /// Warp 0 sends signal 5 once; every other warp waits for it.
    const ONE_SIG: [u32; 8] =
        [CSRR_X5_XWARPID, LI_X6_5, BNE_X5_X0_12, SIG_X6, WDONE, LI_X7_1, WAIT_X6_X7, WDONE];

    #[test]
    fn signal_words_decode_as_written() {
        assert_eq!(decode(LI_X6_5), Some(Instruction::Addi { rd: 6, rs1: 0, imm: 5 }));
        assert_eq!(decode(LI_X7_1), Some(Instruction::Addi { rd: 7, rs1: 0, imm: 1 }));
        assert_eq!(decode(SIG_X6), Some(Instruction::Sig { rs1: 6 }));
        assert_eq!(decode(WAIT_X6_X7), Some(Instruction::Wait { rs1: 6, rs2: 7 }));
    }

    #[test]
    fn a_waiting_warp_takes_no_turn_until_the_sig_it_waits_for() {
        let mut machine = Machine::new(rom_of(&ONE_SIG), BUDGET);
        // Warp 1 reaches its wait first, and waits after it.
        for _ in 0..5 {
            machine.turn(1).unwrap();
        }
        assert_eq!(pc_of(&machine, 1), 28);
        assert!(!machine.runnable().contains(&1));
        let budget = machine.budgets[1];

        for _ in 0..4 {
            machine.turn(0).unwrap();
        }
        assert_eq!(machine.signals.count(5), 1);
        assert!(machine.runnable().contains(&1));
        assert_eq!(machine.budgets[1], budget);
    }

    #[test]
    fn a_sig_ends_the_wait_whichever_comes_first() {
        let machine = Machine::new(rom_of(&ONE_SIG), BUDGET);
        let (outcome, reference) = machine.clone().run(&mut RoundRobin::new());
        assert_eq!(outcome, Outcome::AllWdone);
        assert_eq!(reference.signal_count(5), 1);
        let reference = reference.close().unwrap();
        // LowestFirst sends the sig before any wait; HighestFirst after all.
        for (outcome, end) in [machine.clone().run(&mut LowestFirst), machine.run(&mut HighestFirst)] {
            assert_eq!(outcome, Outcome::AllWdone);
            end.close().unwrap().assert_same_state(&reference);
        }
    }

    #[test]
    fn a_producer_and_its_consumers_take_turns_through_two_signals() {
        // The example of spec/RACES.md §3.1: warp 0 produces, the others
        // consume, for ROUNDS rounds. x8 is each warp's target and x9 its
        // rounds left.
        const ROUNDS: u32 = 3;
        let consumers = WARPS_PER_MACHINE as u32 - 1;
        let addi = |rd: u32, rs1: u32, imm: i32| (imm as u32 & 0xFFF) << 20 | rs1 << 15 | rd << 7 | 0x13;
        let bne_x9_x0_back_16: u32 = 0xFE0498E3;
        assert_eq!(decode(bne_x9_x0_back_16), Some(Instruction::Bne { rs1: 9, rs2: 0, imm: -16i32 as u32 }));
        let bne_x5_x0_28: u32 = 0x00029E63;
        assert_eq!(decode(bne_x5_x0_28), Some(Instruction::Bne { rs1: 5, rs2: 0, imm: 28 }));
        let sig = |rs1: u32| rs1 << 15 | 0x500B;
        let wait = |rs1: u32, rs2: u32| rs2 << 20 | rs1 << 15 | 0x105B;
        let machine = Machine::new(rom_of(&[
            CSRR_X5_XWARPID,
            addi(6, 0, 5), // signal 5: the buffer is full
            addi(7, 0, 6), // signal 6: a consumer has used it
            addi(8, 0, 0),
            addi(9, 0, ROUNDS as i32),
            bne_x5_x0_28,
            // The producer, at 24.
            sig(6),
            addi(8, 8, consumers as i32),
            wait(7, 8),
            addi(9, 9, -1),
            bne_x9_x0_back_16,
            WDONE,
            // Each consumer, at 48.
            addi(8, 8, 1),
            wait(6, 8),
            sig(7),
            addi(9, 9, -1),
            bne_x9_x0_back_16,
            WDONE,
        ]), BUDGET);

        let (outcome, reference) = machine.clone().run(&mut RoundRobin::new());
        assert_eq!(outcome, Outcome::AllWdone);
        assert_eq!(reference.signal_count(5), ROUNDS);
        assert_eq!(reference.signal_count(6), ROUNDS * consumers);
        let reference = reference.close().unwrap();
        for (outcome, end) in [machine.clone().run(&mut LowestFirst), machine.run(&mut HighestFirst)] {
            assert_eq!(outcome, Outcome::AllWdone);
            end.close().unwrap().assert_same_state(&reference);
        }
    }

    #[test]
    fn the_wait_that_leaves_every_warp_waiting_is_illegal() {
        // Every warp waits for a sig that no warp sends.
        let machine = Machine::new(rom_of(&[LI_X6_5, LI_X7_1, WAIT_X6_X7, WDONE]), BUDGET);
        let mut before = machine.clone();
        for _ in 0..2 {
            before.step_all().unwrap();
        }
        for wid in 0..WARPS_PER_MACHINE - 1 {
            before.turn(wid).unwrap();
        }
        let (outcome, end) = machine.run(&mut RoundRobin::new());

        let violation = Illegal::EveryWarpWaiting.into();
        assert_eq!(outcome, Outcome::Illegal { warp_id: WARPS_PER_MACHINE - 1, threads: ALL_THREADS, pc: 8, violation, with: vec![] });
        end.close().unwrap().assert_same_state(&before);
    }

    #[test]
    fn the_wdone_that_leaves_only_waiting_warps_is_illegal() {
        // Warp 0 finishes without the sig the others wait for. HighestFirst
        // runs it last, so its wdone is what completes the deadlock.
        let program = [CSRR_X5_XWARPID, BNE_X5_X0_12, WDONE, NOP, LI_X6_5, LI_X7_1, WAIT_X6_X7, WDONE];
        let (outcome, end) = Machine::new(rom_of(&program), BUDGET).run(&mut HighestFirst);

        let violation = Illegal::EveryWarpWaiting.into();
        assert_eq!(outcome, Outcome::Illegal { warp_id: 0, threads: ALL_THREADS, pc: 8, violation, with: vec![] });
        assert!(!end.close().unwrap().warps[0].is_done());
    }

    #[test]
    fn a_wait_with_a_warp_out_of_budget_is_a_timeout_not_a_deadlock() {
        // Warp 0 spins; it might still have sent the sig the others wait for.
        let program = [CSRR_X5_XWARPID, BNE_X5_X0_12, J_SELF, NOP, LI_X6_5, LI_X7_1, WAIT_X6_X7, WDONE];
        let machine = Machine::new(rom_of(&program), BUDGET);
        for (outcome, end) in [machine.clone().run(&mut LowestFirst), machine.run(&mut HighestFirst)] {
            assert_eq!(outcome, Outcome::Timeout);
            assert_eq!(end.close().unwrap().budgets[0], 0);
        }
    }

    #[test]
    #[should_panic(expected = "which cannot run")]
    fn run_panics_if_the_schedule_picks_a_warp_that_cannot_run() {
        struct Always0;
        impl Schedule for Always0 {
            fn next(&mut self, _: &[usize]) -> usize {
                0
            }
        }
        Machine::new(rom_of(&[WDONE]), BUDGET).run(&mut Always0);
    }
}
