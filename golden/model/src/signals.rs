//! Signals between warps (spec/RACES.md §3.1). A signal is a count named by
//! an ID: `sig` adds one to it, and `wait` waits until it reaches a target.
//! The counts are the machine's, shared by every warp, as the address space
//! is.
//!
//! A count does not wrap: a `sig` past its top is illegal. The plan, if
//! kernels need more `sig`s than a count holds, is a count that wraps and is
//! compared modulo its width (spec/RACES.md §6.1). That changes `eval_sig`,
//! `eval_wait` and `reached`, and nothing outside this file.

use crate::geometry::{SIGNALS_PER_MACHINE, SIGNAL_COUNT_BITS};
use crate::illegal::Illegal;

/// The highest value of a count.
pub const SIGNAL_COUNT_MAX: u32 = u32::MAX >> (32 - SIGNAL_COUNT_BITS);

/// What a warp waits for: the count of signal `id` to reach `target`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Waiting {
    pub id: usize,
    pub target: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signals {
    /// How many `sig`s on each ID have taken effect.
    counts: [u32; SIGNALS_PER_MACHINE],
}

impl Default for Signals {
    fn default() -> Self {
        Self::new()
    }
}

impl Signals {
    /// Every count starts at zero.
    pub fn new() -> Self {
        Self { counts: [0; SIGNALS_PER_MACHINE] }
    }

    /// The count of signal `id`.
    ///
    /// Panics: if there is no such signal.
    pub fn count(&self, id: usize) -> u32 {
        self.counts[id]
    }

    /// Whether the count `waiting` names has reached its target.
    pub fn reached(&self, waiting: Waiting) -> bool {
        self.counts[waiting.id] >= waiting.target
    }

    /// The signal an instruction names by the value `id` of its register.
    fn id(id: u32) -> Result<usize, Illegal> {
        usize::try_from(id).ok().filter(|&id| id < SIGNALS_PER_MACHINE).ok_or(Illegal::NoSuchSignal)
    }

    /// Checks a `sig` on the signal `id`, and gives the signal that
    /// [`Signals::commit_sig`] then adds one to.
    pub fn eval_sig(&self, id: u32) -> Result<usize, Illegal> {
        let id = Self::id(id)?;
        if self.counts[id] == SIGNAL_COUNT_MAX {
            return Err(Illegal::SignalCountOverflow);
        }
        Ok(id)
    }

    /// Adds one to the count of signal `id`, which [`Signals::eval_sig`]
    /// checked.
    pub fn commit_sig(&mut self, id: usize) {
        assert!(self.counts[id] < SIGNAL_COUNT_MAX, "eval_sig checked that the count is not at its top");
        self.counts[id] += 1;
    }

    /// Checks a `wait` for the signal `id` to reach `target`, and gives what
    /// the warp then waits for, or `None` if the count is there already.
    pub fn eval_wait(&self, id: u32, target: u32) -> Result<Option<Waiting>, Illegal> {
        let id = Self::id(id)?;
        if target > SIGNAL_COUNT_MAX {
            return Err(Illegal::UnreachableTarget);
        }
        let waiting = Waiting { id, target };
        Ok((!self.reached(waiting)).then_some(waiting))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sig_adds_one_and_a_wait_sees_how_many_there_are() {
        let mut signals = Signals::new();
        assert_eq!(signals.eval_wait(5, 0), Ok(None));
        assert_eq!(signals.eval_wait(5, 2), Ok(Some(Waiting { id: 5, target: 2 })));

        for _ in 0..2 {
            let id = signals.eval_sig(5).unwrap();
            signals.commit_sig(id);
        }
        assert_eq!(signals.count(5), 2);
        assert_eq!(signals.eval_wait(5, 2), Ok(None));
        assert_eq!(signals.eval_wait(5, 3), Ok(Some(Waiting { id: 5, target: 3 })));
        // Each ID has a count of its own.
        assert_eq!(signals.count(4), 0);
    }

    #[test]
    fn an_id_that_does_not_exist_is_illegal() {
        let signals = Signals::new();
        let last = SIGNALS_PER_MACHINE as u32 - 1;
        assert_eq!(signals.eval_sig(last), Ok(last as usize));
        for id in [last + 1, u32::MAX] {
            assert_eq!(signals.eval_sig(id), Err(Illegal::NoSuchSignal));
            assert_eq!(signals.eval_wait(id, 0), Err(Illegal::NoSuchSignal));
        }
    }

    #[test]
    fn a_count_does_not_pass_its_top() {
        let mut signals = Signals::new();
        signals.counts[0] = SIGNAL_COUNT_MAX - 1;
        signals.commit_sig(signals.eval_sig(0).unwrap());
        assert_eq!(signals.count(0), SIGNAL_COUNT_MAX);
        assert_eq!(signals.eval_sig(0), Err(Illegal::SignalCountOverflow));
        assert_eq!(signals.eval_wait(0, SIGNAL_COUNT_MAX), Ok(None));
    }

    #[test]
    fn a_target_above_the_top_is_illegal() {
        let signals = Signals::new();
        let top = Waiting { id: 0, target: SIGNAL_COUNT_MAX };
        assert_eq!(signals.eval_wait(0, SIGNAL_COUNT_MAX), Ok(Some(top)));
        if SIGNAL_COUNT_BITS < 32 {
            assert_eq!(signals.eval_wait(0, SIGNAL_COUNT_MAX + 1), Err(Illegal::UnreachableTarget));
        }
    }
}
