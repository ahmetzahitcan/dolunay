use std::array;

use crate::{address_space::AddressSpace, geometry::WARPS_PER_MACHINE, illegal::Illegal, warp::Warp};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Machine {
    warps: [Warp; WARPS_PER_MACHINE],
    address_space: AddressSpace,
}

// Constructors
impl Machine {
    pub fn new(address_space: AddressSpace) -> Self {
        Self {
            warps: array::from_fn(Warp::new),
            address_space,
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

// Step functions
impl Machine {
    /// Gives every warp one turn, in order of ID: the only order the spec
    /// allows (CONTRACT.md §2, "Scheduling"). A warp that has executed `wdone`
    /// is skipped. Stops at the first illegal step and returns it with its
    /// warp's ID; the warps after it do not take their turn.
    pub fn step_all(&mut self) -> Result<(), (usize, Illegal)> {
        for (wid, warp) in self.warps.iter_mut().enumerate() {
            if !warp.is_done() {
                warp.step(&mut self.address_space).map_err(|e| (wid, e))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_space::ROM_SIZE;

    // Every warp starts at INITIAL_PC and runs the same program, so a warp's
    // PC tells how many steps it has taken.
    const NOP: u32 = 0x00000013; // addi x0, x0, 0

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
        let mut machine = Machine::new(rom_of(&[NOP]));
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
        use crate::control_unit::{decode, Csr, Instruction::{Bne, Csrrs, Wdone}};
        const CSRR_X5_XWARPID: u32 = 0xCC0022F3; // csrrs x5, xwarpid, x0
        const BNE_X5_X0_12: u32 = 0x00029663; // bne x5, x0, 12
        const WDONE: u32 = 0x0000000B; // spec/ISA.md §4
        assert_eq!(decode(CSRR_X5_XWARPID), Some(Csrrs { rd: 5, rs1: 0, csr: Csr::XWARPID }));
        assert_eq!(decode(BNE_X5_X0_12), Some(Bne { rs1: 5, rs2: 0, imm: 12 }));
        assert_eq!(decode(WDONE), Some(Wdone));
        let mut machine = Machine::new(rom_of(&[CSRR_X5_XWARPID, BNE_X5_X0_12, WDONE, NOP, NOP, NOP, NOP]));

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
        let mut machine = Machine::new(rom_of(&[ADDI_X7_X5_0]));
        for (wid, warp) in machine.warps.iter_mut().enumerate() {
            if wid != MID {
                for t in warp.threads_mut() {
                    t.xregs.write(5, 1);
                }
            }
        }
        let addrs_before = machine.address_space.clone();
        let mid_before = machine.warps[MID].clone();

        assert_eq!(machine.step_all(), Err((MID, Illegal::UnwrittenRegister)));
        // The warps before it took their turn; it changed nothing, and the
        // warps after it did not take theirs.
        for wid in 0..WARPS_PER_MACHINE {
            let expected_pc = if wid < MID { 4 } else { 0 };
            assert_eq!(pc_of(&machine, wid), expected_pc, "warp {wid}");
        }
        assert_eq!(machine.warps[MID], mid_before);
        assert_eq!(machine.address_space, addrs_before);
    }
}
