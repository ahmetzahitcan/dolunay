use std::array;

use crate::{
    address_space::AddressSpace, geometry::WARPS_PER_MACHINE, illegal::Violation, inspector::Inspector,
    schedule::Schedule, warp::{thread_mask, Warp},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    warps: [Warp; WARPS_PER_MACHINE],
    address_space: AddressSpace,
    /// How many more instructions each warp may execute, by warp ID
    /// (spec/RACES.md §5.4).
    budgets: [u64; WARPS_PER_MACHINE],
}

/// How a run ended (CONTRACT.md §1, guarantee 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Every warp has executed `wdone`.
    AllWdone,
    /// Every warp that has not executed `wdone` has run out of its budget.
    Timeout,
    /// The active path of warp `warp_id`, whose threads are the mask `threads`
    /// (bit t for thread t), commits `violation` by the instruction at `pc`
    /// (CONTRACT.md §4).
    Illegal { warp_id: usize, threads: u32, pc: u32, violation: Violation },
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
            budgets: [budget; WARPS_PER_MACHINE],
        }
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
    pub fn run(mut self, schedule: &mut impl Schedule) -> (Outcome, Inspector) {
        let outcome = loop {
            let runnable = self.runnable();
            if runnable.is_empty() {
                break if self.warps.iter().all(Warp::is_done) { Outcome::AllWdone } else { Outcome::Timeout };
            }
            let warp_id = schedule.next(&runnable);
            assert!(runnable.contains(&warp_id), "the schedule picked warp {warp_id}, which cannot run");
            if let Err(illegal) = self.turn(warp_id) {
                break illegal;
            }
        };
        (outcome, Inspector::new(self))
    }

    /// The IDs of the warps that can take a turn, ascending: those that have
    /// neither executed `wdone` nor run out of their budget.
    fn runnable(&self) -> Vec<usize> {
        (0..WARPS_PER_MACHINE).filter(|&wid| !self.warps[wid].is_done() && self.budgets[wid] > 0).collect()
    }

    /// Executes one instruction of warp `warp_id`. An illegal one changes
    /// nothing, and is returned as the `Outcome::Illegal` that ends the run.
    fn turn(&mut self, warp_id: usize) -> Result<(), Outcome> {
        let warp = &mut self.warps[warp_id];
        let step = warp.eval(&self.address_space).map_err(|violation| {
            let path = warp.active_path();
            Outcome::Illegal { warp_id, threads: thread_mask(path), pc: path.pc(), violation }
        })?;
        warp.commit(step, &mut self.address_space);
        self.budgets[warp_id] -= 1;
        Ok(())
    }

    /// Gives every warp that can run one turn, in order of ID, and stops at
    /// the first illegal instruction. For tests that look at a machine before
    /// its run ends.
    #[cfg(test)]
    pub(crate) fn step_all(&mut self) -> Result<(), Outcome> {
        self.runnable().into_iter().try_for_each(|wid| self.turn(wid))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_space::{ROM_SIZE, SCRATCHPAD_BASE};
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
        AddressSpace::new(rom)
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
            Err(Outcome::Illegal { warp_id: MID, threads: ALL_THREADS, pc: 0, violation: Illegal::UnwrittenRegister.with_culprit(0) })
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
            Outcome::Illegal { warp_id: 1, threads: ALL_THREADS, pc: 16, violation: Illegal::IllegalInstruction.into() }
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

        assert_eq!(outcome, Outcome::Illegal { warp_id: 0, threads: 1, pc: 8, violation: Illegal::PartialWdone.into() });
        assert_eq!(end.close(), Some(before));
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
            assert!(end.close().unwrap() == reference);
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
