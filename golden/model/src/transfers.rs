//! The transfers that warps issue (spec/MEMORY.md §3). A transfer copies its
//! whole block at the instruction that issues it (§3.4), so all that is left to
//! remember of it is that its warp has issued one more. These counts are the
//! machine's, as the signals' are, because any warp may wait for a transfer of
//! any other (§3.3).

use crate::geometry::{HANDLE_WARP_ID_BITS, MAIN_MEMORY_SIZE, SCRATCHPAD_BASE, SCRATCHPAD_SIZE, WARPS_PER_MACHINE};
use crate::illegal::Illegal;

const _: () = assert!(WARPS_PER_MACHINE <= 1 << HANDLE_WARP_ID_BITS, "a handle has room for every warp's ID");

/// The largest number a count can hold, in the bits of a handle that the warp's
/// ID leaves (spec/MEMORY.md §3.2).
const TRANSFER_COUNT_MAX: u32 = u32::MAX >> HANDLE_WARP_ID_BITS;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transfers {
    /// How many transfers each warp has issued, by warp ID.
    issued: [u32; WARPS_PER_MACHINE],
}

impl Default for Transfers {
    /// No warp has issued any.
    fn default() -> Self {
        Self { issued: [0; WARPS_PER_MACHINE] }
    }
}

impl Transfers {
    /// Checks that warp `warp_id` may issue one more transfer, and gives that
    /// transfer's handle: the warp's ID in the high bits, and in the low bits
    /// how many transfers the warp has issued before it (spec/MEMORY.md §3.2).
    pub fn eval_issue(&self, warp_id: usize) -> Result<u32, Illegal> {
        let count = self.issued[warp_id];
        if count == TRANSFER_COUNT_MAX {
            return Err(Illegal::TransferCountOverflow);
        }
        Ok((warp_id as u32) << (u32::BITS - HANDLE_WARP_ID_BITS) | count)
    }

    /// Counts one more transfer of warp `warp_id`, which
    /// [`Transfers::eval_issue`] checked.
    pub fn commit_issue(&mut self, warp_id: usize) {
        assert!(self.issued[warp_id] < TRANSFER_COUNT_MAX, "eval_issue checked that the count is not at its top");
        self.issued[warp_id] += 1;
    }
}

/// Checks the operands of a transfer (spec/MEMORY.md §3.1): both addresses are
/// word-aligned, the length is that of one or more words, and each block lies
/// wholly in its memory.
pub fn check_blocks(scratchpad_address: u32, main_address: u32, length: u32) -> Result<(), Illegal> {
    if !scratchpad_address.is_multiple_of(4) || !main_address.is_multiple_of(4) {
        return Err(Illegal::UnalignedAccess);
    }
    if length == 0 || !length.is_multiple_of(4) {
        return Err(Illegal::InvalidTransferLength);
    }
    // In 64 bits, because the end of a block may be past the last address.
    let lies_in = |address: u32, base: u32, size: usize| {
        address >= base && address as u64 + length as u64 <= base as u64 + size as u64
    };
    if !lies_in(scratchpad_address, SCRATCHPAD_BASE, SCRATCHPAD_SIZE) || !lies_in(main_address, 0, MAIN_MEMORY_SIZE) {
        return Err(Illegal::TransferOutsideMemory);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_handle_is_the_warps_id_and_how_many_transfers_it_issued_before() {
        // spec/MEMORY.md §3.2. Another warp's transfers change nothing.
        let last = WARPS_PER_MACHINE - 1;
        let id = (last as u32) << (32 - HANDLE_WARP_ID_BITS);
        let mut transfers = Transfers::default();
        for count in 0..3 {
            assert_eq!(transfers.eval_issue(last), Ok(id | count));
            transfers.commit_issue(last);
            transfers.commit_issue(0);
        }
    }

    #[test]
    fn a_warp_issues_no_more_transfers_than_a_count_can_hold() {
        // spec/MEMORY.md §3.2: the last handle's count is one below the top.
        let mut transfers = Transfers::default();
        transfers.issued[0] = TRANSFER_COUNT_MAX - 1;
        assert_eq!(transfers.eval_issue(0), Ok(TRANSFER_COUNT_MAX - 1));
        transfers.commit_issue(0);
        assert_eq!(transfers.eval_issue(0), Err(Illegal::TransferCountOverflow));
    }
}
