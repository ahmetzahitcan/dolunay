//! Which warp takes the next turn. Warps run in any interleaving
//! (spec/RACES.md §1), so a run takes its interleaving from a [`Schedule`];
//! [`RoundRobin`] gives the reference run's (spec/RACES.md §5.2).

/// Picks the warp that takes each turn of a run.
pub trait Schedule {
    /// The ID of the warp that takes the next turn, one of `runnable`: the IDs
    /// of the warps that can take it, ascending, never empty.
    fn next(&mut self, runnable: &[usize]) -> usize;
}

/// Gives the warps turns in order of ID, from the lowest again after the
/// highest, skipping those that cannot run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoundRobin {
    /// The warp that took the last turn.
    last: Option<usize>,
}

impl RoundRobin {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Schedule for RoundRobin {
    fn next(&mut self, runnable: &[usize]) -> usize {
        let after_last = runnable.iter().copied().find(|&wid| self.last.is_none_or(|last| wid > last));
        let wid = after_last.unwrap_or(runnable[0]);
        self.last = Some(wid);
        wid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_robin_takes_warps_in_id_order_and_wraps() {
        let mut schedule = RoundRobin::new();
        let turns: Vec<_> = (0..7).map(|_| schedule.next(&[0, 1, 2])).collect();
        assert_eq!(turns, [0, 1, 2, 0, 1, 2, 0]);
    }

    #[test]
    fn round_robin_skips_warps_that_cannot_run() {
        let mut schedule = RoundRobin::new();
        assert_eq!(schedule.next(&[1, 2, 4]), 1);
        // Warp 2 stops, and then warp 4, the last to take a turn.
        assert_eq!(schedule.next(&[1, 4]), 4);
        assert_eq!(schedule.next(&[1, 3]), 1);
        // A warp that can run again takes its place in the order.
        assert_eq!(schedule.next(&[0, 1, 2, 3]), 2);
    }
}
