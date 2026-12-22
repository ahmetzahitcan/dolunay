//! A second opinion on races and broken splits, for tests only. It keeps the
//! whole history of a run and applies spec/RACES.md §2–§4 to it literally, as
//! a graph of turns, and checks the run's outcome and report against that. It
//! is slow, and shares no code with `races.rs`.
//!
//! It takes the accesses of an instruction from its [`Step`], as `races.rs`
//! does, so it cannot find a wrong one there; and it does not judge other
//! illegal acts.

use std::collections::BTreeMap;

use crate::address_space::{Access, AccessKind};
use crate::illegal::{Illegal, Violation};
use crate::inspector::Inspector;
use crate::machine::{Machine, Outcome};
use crate::races::{Earlier, Shared};
use crate::schedule::Schedule;
use crate::signals::SignalTarget;
use crate::warp::Step;

/// Runs `machine` as [`Machine::run`] does, and checks what the run says about
/// races and broken splits.
///
/// Panics: if it is wrong.
pub fn run(machine: Machine, schedule: &mut impl Schedule) -> (Outcome, Inspector) {
    let mut turns = Vec::new();
    let (outcome, end) = machine.run_watched(schedule, |warp_id, step| turns.push(Turn::new(warp_id, step)));
    History::new(turns).assert_right_about(&outcome);
    (outcome, end)
}

struct Turn {
    warp_id: usize,
    threads: u32,
    pc: u32,
    accesses: Vec<Access>,
    once_for_the_path: bool,
    sig: Option<usize>,
    wait: Option<SignalTarget>,
}

impl Turn {
    fn new(warp_id: usize, step: &Step) -> Self {
        Self {
            warp_id,
            threads: step.threads(),
            pc: step.pc(),
            accesses: step.accesses().to_vec(),
            once_for_the_path: step.accesses_once_for_the_path(),
            sig: step.sig(),
            wait: step.wait(),
        }
    }
}

/// The addresses of the words an access touches (spec/RACES.md §2).
fn words(access: &Access) -> Vec<u32> {
    let mut words: Vec<u32> = (access.address..access.address + access.size).map(|byte| byte / 4 * 4).collect();
    words.dedup();
    words
}

/// Whether two accesses of different warps to one word conflict
/// (spec/RACES.md §2).
fn conflict(a: AccessKind, b: AccessKind) -> bool {
    let order_independent = match (a, b) {
        (
            AccessKind::Atomic { op: a, discards_old: true },
            AccessKind::Atomic { op: b, discards_old: true },
        ) => a == b,
        _ => false,
    };
    (a != AccessKind::Load || b != AccessKind::Load) && !order_independent
}

struct History {
    turns: Vec<Turn>,
    /// `before[b][a]`: whether turn `a` happens before turn `b`.
    before: Vec<Vec<bool>>,
    /// Every turn's accesses to each word, in the order of the run.
    by_word: BTreeMap<u32, Vec<(usize, AccessKind)>>,
}

impl History {
    fn new(turns: Vec<Turn>) -> Self {
        let mut history = Self { turns, before: Vec::new(), by_word: BTreeMap::new() };
        for b in 0..history.turns.len() {
            let before = history.happens_before(b);
            history.before.push(before);
            for access in &history.turns[b].accesses {
                for word in words(access) {
                    let accesses = history.by_word.entry(word).or_default();
                    // Threads that do the same to one word are one entry.
                    if !accesses.contains(&(b, access.kind)) {
                        accesses.push((b, access.kind));
                    }
                }
            }
        }
        history
    }

    /// Which turns happen before turn `b` (spec/RACES.md §3), given those
    /// before every earlier one.
    fn happens_before(&self, b: usize) -> Vec<bool> {
        let mut before = vec![false; self.turns.len()];
        let mut add = |a: usize| {
            before[a] = true;
            for (before, &also) in before.iter_mut().zip(&self.before[a]) {
                *before |= also;
            }
        };
        let warp_id = self.turns[b].warp_id;
        // Edge 1: the warp's own order.
        let Some(last) = (0..b).rev().find(|&a| self.turns[a].warp_id == warp_id) else { return before };
        add(last);
        // Edge 4: the first `target` sigs come before a wait. They may take
        // effect after the wait's own turn, but not after the warp's next.
        if let Some(SignalTarget { id, target }) = self.turns[last].wait {
            let sigs = self.sigs(id, b);
            assert!(sigs.len() >= target as usize, "warp {warp_id} did not wait");
            sigs[..target as usize].iter().for_each(|&sig| add(sig));
        }
        before
    }

    /// The `sig`s on signal `id` before turn `end` in the run: the *j*-th is at
    /// *j* - 1.
    fn sigs(&self, id: usize, end: usize) -> Vec<usize> {
        (0..end).filter(|&turn| self.turns[turn].sig == Some(id)).collect()
    }

    /// The accesses before turn `b` in the run that race with its accesses to
    /// `word` of kind `kind` (spec/RACES.md §4).
    fn races(&self, b: usize, word: u32, kind: AccessKind) -> impl Iterator<Item = usize> {
        self.by_word[&word].iter().filter(move |&&(a, other)| {
            a < b
                && self.turns[a].warp_id != self.turns[b].warp_id
                && conflict(other, kind)
                && !self.before[b][a]
        })
        .map(|&(a, _)| a)
    }

    fn assert_right_about(&self, outcome: &Outcome) {
        let end = self.turns.len();
        match outcome {
            Outcome::AllWdone | Outcome::Timeout => self.assert_nothing_missed(end),
            Outcome::Illegal { violation, .. } => match violation.rule {
                Illegal::Race => {
                    self.assert_nothing_missed(end - 1);
                    assert_eq!(Some(outcome), self.race(end - 1).as_ref(), "not the race it reports");
                }
                Illegal::BrokenSplit => {
                    self.assert_nothing_missed(end - 1);
                    assert_eq!(Some(outcome), self.broken_split(end - 1).as_ref(), "not the broken split it reports");
                }
                // The wait or wdone it refuses is in the history.
                Illegal::EveryWarpWaiting => self.assert_nothing_missed(end - 1),
                // An instruction with no `Step` is not.
                _ => self.assert_nothing_missed(end),
            },
        }
    }

    /// Checks that nothing races and no split is broken among the first `end`
    /// turns.
    fn assert_nothing_missed(&self, end: usize) {
        for (&word, accesses) in &self.by_word {
            for &(b, kind) in accesses.iter().filter(|&&(b, _)| b < end) {
                if let Some(a) = self.races(b, word, kind).next() {
                    unreachable!("missed a race on {word:#x}: {} and {}", self.name(a), self.name(b));
                }
            }
        }
        for wait in 0..end {
            let Some(SignalTarget { id, target }) = self.turns[wait].wait else { continue };
            let sigs = self.sigs(id, end);
            let (first, later) = sigs.split_at(sigs.len().min(target as usize));
            for &b in later {
                for &a in first {
                    assert!(
                        self.before[b][a],
                        "missed that {} splits {} and {}",
                        self.name(wait), self.name(a), self.name(b),
                    );
                }
            }
        }
    }

    fn name(&self, turn: usize) -> String {
        format!("turn {turn} (warp {}, pc {:#x})", self.turns[turn].warp_id, self.turns[turn].pc)
    }

    /// What CONTRACT.md §4 reports for a race of turn `b`, if it races.
    fn race(&self, b: usize) -> Option<Outcome> {
        let turn = &self.turns[b];
        // The first offender, by thread ID, and its lowest word.
        let (culprit, word) = turn
            .accesses
            .iter()
            .flat_map(|access| words(access).into_iter().map(move |word| (access, word)))
            .filter(|&(access, word)| self.races(b, word, access.kind).next().is_some())
            .map(|(access, word)| ((!turn.once_for_the_path).then(|| access.thread_ids[0]), word))
            .min()?;
        // The latest access that races with the offender's, and the threads
        // that make it.
        let a = turn
            .accesses
            .iter()
            .filter(|access| culprit.is_none_or(|thread| access.thread_ids == [thread]) && words(access).contains(&word))
            .flat_map(|access| self.races(b, word, access.kind))
            .max()?;
        let threads = self.turns[a]
            .accesses
            .iter()
            .filter(|access| words(access).contains(&word))
            .flat_map(|access| &access.thread_ids)
            .fold(0, |mask, thread| mask | 1 << thread);
        let Turn { warp_id, pc, .. } = self.turns[a];
        let with = vec![Earlier { warp_id, threads, pc, on: Shared::Word(word) }];
        Some(self.illegal(b, Violation { rule: Illegal::Race, culprit }, with))
    }

    /// What CONTRACT.md §4 reports for a split that turn `b` breaks, if it
    /// breaks one.
    fn broken_split(&self, b: usize) -> Option<Outcome> {
        let with = if let Some(id) = self.turns[b].sig {
            let sigs = self.sigs(id, b);
            // The waits that split off this `sig`.
            let splits: Vec<(u32, usize)> = (0..b)
                .filter_map(|turn| self.turns[turn].wait.filter(|w| w.id == id).map(|w| (w.target, turn)))
                .filter(|&(target, _)| target > 0 && target as usize <= sigs.len())
                .collect();
            let largest = splits.iter().map(|&(target, _)| target).max()?;
            let waits = splits.iter().filter(|&&(target, _)| target == largest).map(|&(_, turn)| turn);
            // The lowest warp's latest.
            let wait = waits.min_by_key(|&turn| (self.turns[turn].warp_id, std::cmp::Reverse(turn)))?;
            let first = sigs[..largest as usize].iter().copied().find(|&a| !self.before[b][a])?;
            [(first, id), (wait, id)]
        } else {
            let SignalTarget { id, target } = self.turns[b].wait?;
            let sigs = self.sigs(id, b);
            let (first, later) = sigs.split_at_checked(target as usize)?;
            later.iter().find_map(|&late| {
                let early = first.iter().copied().find(|&a| !self.before[late][a])?;
                Some([(early, id), (late, id)])
            })?
        };
        let with = with.map(|(turn, id)| {
            let Turn { warp_id, threads, pc, .. } = self.turns[turn];
            Earlier { warp_id, threads, pc, on: Shared::Signal(id) }
        });
        Some(self.illegal(b, Violation { rule: Illegal::BrokenSplit, culprit: None }, with.to_vec()))
    }

    fn illegal(&self, turn: usize, violation: Violation, with: Vec<Earlier>) -> Outcome {
        let Turn { warp_id, threads, pc, .. } = self.turns[turn];
        Outcome::Illegal { warp_id, threads, pc, violation, with }
    }
}
