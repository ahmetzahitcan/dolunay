//! The observation of a run (CONTRACT.md §4): how it ended, and the whole state
//! it ended in, as text that is easy to read and simple to parse. The model and
//! the RTL are compared through it alone.

use crate::{
    geometry::{SCRATCHPAD_BASE, SCRATCHPAD_SIZE, SIGNALS_PER_MACHINE, THREADS_PER_WARP, WARPS_PER_MACHINE},
    inspector::{Inspector, ThreadInspector}, machine::Outcome, races::{Earlier, Shared},
};

/// How many bytes a `spad` line shows, from an address that is a multiple of it.
const SPAD_LINE: u32 = 16;
const _: () = assert!(
    SCRATCHPAD_BASE.is_multiple_of(SPAD_LINE) && (SCRATCHPAD_SIZE as u32).is_multiple_of(SPAD_LINE),
    "the scratchpad is whole `spad` lines",
);

/// The observation of a run that ended as `outcome`, in the state `end`.
pub fn observation(outcome: &Outcome, end: &Inspector) -> String {
    let mut lines = vec![
        "# dolunay-observation v0".to_string(),
        format!("geometry      {WARPS_PER_MACHINE}x{THREADS_PER_WARP}"),
    ];
    lines.extend(termination_lines(outcome));
    lines.extend((0..SIGNALS_PER_MACHINE).map(|id| format!("signal {id} count={:#x}", end.signal_count(id))));
    lines.extend(end.warps().flat_map(|warp| warp.threads()).map(thread_line));
    let scratchpad = SCRATCHPAD_BASE..SCRATCHPAD_BASE + SCRATCHPAD_SIZE as u32;
    lines.extend(scratchpad.step_by(SPAD_LINE as usize).filter_map(|address| spad_line(end, address)));
    lines.join("\n") + "\n"
}

/// How the run ended and, if it was illegal, the instruction that was and the
/// earlier ones it broke the rule together with.
fn termination_lines(outcome: &Outcome) -> Vec<String> {
    match outcome {
        Outcome::AllWdone => vec!["termination   all-wdone".to_string()],
        Outcome::Timeout => vec!["termination   timeout".to_string()],
        Outcome::Illegal { warp_id, threads, pc, violation, with } => {
            let thread = violation.culprit.map_or(String::new(), |t| format!(" thread={t}"));
            let rule = violation.rule;
            let mut lines = vec![
                "termination   illegal".to_string(),
                format!("illegal       warp={warp_id} threads={threads:#x} pc={pc:#x}{thread} rule={rule}"),
            ];
            lines.extend(with.iter().map(|Earlier { warp_id, threads, pc, on }| {
                let on = match on {
                    Shared::Word(address) => format!("word={address:#x}"),
                    Shared::Signal(id) => format!("signal={id}"),
                };
                format!("with          warp={warp_id} threads={threads:#x} pc={pc:#x} {on}")
            }));
            lines
        }
    }
}

/// The thread's PC, and what it has written of `fflags` and its registers. x0
/// is always zero, so it is not shown.
fn thread_line(thread: ThreadInspector) -> String {
    let fflags = thread.fflags().map(|value| ("fflags".to_string(), value as u32));
    let xregs = (1..32).filter_map(|r| Some((format!("x{r}"), thread.xreg(r)?)));
    let fregs = (0..32).filter_map(|r| Some((format!("f{r}"), thread.freg(r)?)));

    let mut line = format!("thread {}.{} pc={:#x}", thread.warp_id(), thread.thread_id(), thread.pc());
    for (name, value) in fflags.into_iter().chain(xregs).chain(fregs) {
        line += &format!(" {name}={value:#x}");
    }
    line
}

/// The bytes from `address` on, or `None` if nothing has written any of them.
fn spad_line(end: &Inspector, address: u32) -> Option<String> {
    let bytes: Vec<Option<u8>> = (address..address + SPAD_LINE).map(|a| end.load_byte(a)).collect();
    if bytes.iter().all(Option::is_none) {
        return None;
    }
    let mut line = format!("spad          {address:#x} :");
    for byte in bytes {
        line += &byte.map_or(" --".to_string(), |b| format!(" {b:02x}"));
    }
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::illegal::Illegal;
    use crate::machine::Machine;
    use crate::schedule::RoundRobin;
    use crate::test_code::{rom_of, sig};
    use crate::thread::Effect;

    const LAST_WARP: usize = WARPS_PER_MACHINE - 1;
    const LAST_THREAD: usize = THREADS_PER_WARP - 1;

    #[test]
    fn an_observation_shows_the_whole_state_and_nothing_that_was_never_written() {
        // Every warp sends signal 5, through x20, and runs out of budget. Only
        // the last thread has written anything else, and only one byte of the
        // scratchpad is written.
        let mut address_space = rom_of(&sig(5));
        let store = address_space.eval_store(0, SCRATCHPAD_BASE + 0x21, 1, 0x0B).unwrap();
        address_space.commit_store(store);
        let mut machine = Machine::new(address_space, 2);
        machine.warp_mut(LAST_WARP).thread_mut(LAST_THREAD).commit(vec![
            Effect::WriteF { rd: 31, value: 0x8000_0000 },
            Effect::WriteF { rd: 0, value: 0x3F80_0000 },
            Effect::WriteX { rd: 31, value: 0xBEEF },
            Effect::WriteX { rd: 1, value: 0 },
            Effect::WriteFflags { value: 0x10 },
        ]);
        let (outcome, end) = machine.run(&mut RoundRobin::new());
        let text = observation(&outcome, &end);

        let mut expected = vec![
            "# dolunay-observation v0".to_string(),
            format!("geometry      {WARPS_PER_MACHINE}x{THREADS_PER_WARP}"),
            "termination   timeout".to_string(),
        ];
        for id in 0..SIGNALS_PER_MACHINE {
            expected.push(format!("signal {id} count={:#x}", if id == 5 { WARPS_PER_MACHINE } else { 0 }));
        }
        for warp in 0..WARPS_PER_MACHINE {
            for thread in 0..THREADS_PER_WARP {
                expected.push(format!("thread {warp}.{thread} pc=0x8 x20=0x5"));
            }
        }
        expected.pop();
        expected.push(format!(
            "thread {LAST_WARP}.{LAST_THREAD} pc=0x8 fflags=0x10 x1=0x0 x20=0x5 x31=0xbeef f0=0x3f800000 f31=0x80000000"
        ));
        let address = SCRATCHPAD_BASE + 0x20;
        expected.push(format!("spad          {address:#x} : -- 0b -- -- -- -- -- -- -- -- -- -- -- -- -- --"));
        for (line, expected) in text.lines().zip(&expected) {
            assert_eq!(line, expected);
        }
        assert_eq!(text.lines().count(), expected.len());
    }

    #[test]
    fn an_illegal_act_is_shown_with_the_instructions_it_is_about() {
        let earlier = |warp_id, on| Earlier { warp_id, threads: 0x1, pc: 0xC, on };
        let lines = |violation, with| {
            termination_lines(&Outcome::Illegal { warp_id: 3, threads: 0xFF, pc: 0x10, violation, with })
        };
        assert_eq!(lines(Illegal::Race.with_culprit(2), vec![earlier(0, Shared::Word(0x1000_0000))]), [
            "termination   illegal",
            "illegal       warp=3 threads=0xff pc=0x10 thread=2 rule=race",
            "with          warp=0 threads=0x1 pc=0xc word=0x10000000",
        ]);
        let sigs = vec![earlier(0, Shared::Signal(5)), earlier(1, Shared::Signal(5))];
        assert_eq!(lines(Illegal::BrokenSplit.into(), sigs), [
            "termination   illegal",
            "illegal       warp=3 threads=0xff pc=0x10 rule=broken-split",
            "with          warp=0 threads=0x1 pc=0xc signal=5",
            "with          warp=1 threads=0x1 pc=0xc signal=5",
        ]);
    }
}
