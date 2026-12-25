//! The observation of a run (CONTRACT.md §4): how it ended, the whole state it
//! ended in and, if asked for, what each instruction wrote, as JSON.

use std::{collections::BTreeMap, fmt::Display, iter::once};

use crate::{
    geometry::{SCRATCHPAD_BASE, SCRATCHPAD_SIZE, SIGNALS_PER_MACHINE, THREADS_PER_WARP, WARPS_PER_MACHINE},
    inspector::{Inspector, ThreadInspector}, machine::{Machine, Outcome}, races::{Earlier, Shared},
    schedule::RoundRobin, thread::Effect, warp::{Step, Warp},
};

/// How many bytes an entry of `spad` or `main` shows, from an address that is a
/// multiple of it.
const MEMORY_ENTRY: u32 = 16;
const _: () = assert!(
    SCRATCHPAD_BASE.is_multiple_of(MEMORY_ENTRY) && (SCRATCHPAD_SIZE as u32).is_multiple_of(MEMORY_ENTRY),
    "the scratchpad is whole `spad` entries",
);

/// Executes `machine` in the reference run (spec/RACES.md §5.2), and returns
/// how it ended and its observation, which has `instructions` only if
/// `with_instructions`: they are long.
pub fn observe(machine: Machine, with_instructions: bool) -> (Outcome, String) {
    let schedule = &mut RoundRobin::new();
    let mut instructions = vec![Vec::new(); WARPS_PER_MACHINE];
    let (outcome, end) = if with_instructions {
        machine.run_recorded(schedule, |step, warp| instructions[warp.warp_id].push(instruction_entry(step, warp)))
    } else {
        machine.run(schedule)
    };

    let counts = (0..SIGNALS_PER_MACHINE).map(|id| end.signal_count(id));
    let registers = end.warps().map(|warp| lines(warp.threads().map(registers_entry)));
    let scratchpad = (SCRATCHPAD_BASE..SCRATCHPAD_BASE + SCRATCHPAD_SIZE as u32).step_by(MEMORY_ENTRY as usize);
    let mut fields = termination_fields(&outcome);
    fields.push(field("signals", list(counts)));
    fields.push(field("registers", list(registers)));
    fields.push(field("spad", lines(scratchpad.filter_map(|address| spad_entry(&end, address)))));
    fields.push(field("main", lines(main_entries(&end))));
    if with_instructions {
        fields.push(field("instructions", list(instructions.into_iter().map(lines))));
    }
    (outcome, format!("{{\n{}\n}}\n", fields.join(",\n")))
}

/// How the run ended and, if it was illegal, the instruction that was and the
/// earlier ones it broke the rule together with.
fn termination_fields(outcome: &Outcome) -> Vec<String> {
    match outcome {
        Outcome::AllWdone => vec![field("termination", string("all-wdone"))],
        Outcome::Timeout => vec![field("termination", string("timeout"))],
        Outcome::Illegal { warp_id, threads, pc, violation, with } => {
            let mut illegal = vec![field("warp", warp_id), field("threads", list(ids(*threads))), field("pc", pc)];
            illegal.extend(violation.culprit.map(|t| field("thread", t)));
            illegal.push(field("rule", string(violation.rule)));
            if !with.is_empty() {
                illegal.push(field("with", lines(with.iter().map(earlier_entry))));
            }
            vec![field("termination", string("illegal")), field("illegal", object(illegal))]
        }
    }
}

fn earlier_entry(Earlier { warp_id, threads, pc, on }: &Earlier) -> String {
    let on = match on {
        Shared::Word(address) => field("word", address),
        Shared::Signal(id) => field("signal", id),
    };
    object([field("warp", warp_id), field("threads", list(ids(*threads))), field("pc", pc), on])
}

/// The thread's PC, and what it has written of `fflags` and its registers. x0
/// is always zero, so it is not shown.
fn registers_entry(thread: ThreadInspector) -> String {
    let fflags = thread.fflags().map(|value| field("fflags", value));
    let xregs = (1..32).filter_map(|r| Some(field(format!("x{r}"), thread.xreg(r)?)));
    let fregs = (0..32).filter_map(|r| Some(field(format!("f{r}"), thread.freg(r)?)));
    object(once(field("pc", thread.pc())).chain(fflags).chain(xregs).chain(fregs))
}

/// The scratchpad's bytes from `address` on, or `None` if nothing has written
/// any of them.
fn spad_entry(end: &Inspector, address: u32) -> Option<String> {
    let bytes: Vec<Option<u8>> = (address..address + MEMORY_ENTRY).map(|a| end.load_byte(a)).collect();
    bytes.iter().any(Option::is_some).then(|| memory_entry(address, &bytes))
}

/// Every entry of main memory with a value in it. They come from the words that
/// have one, because main memory is too large to look at every address.
fn main_entries(end: &Inspector) -> impl Iterator<Item = String> {
    let mut entries: BTreeMap<u32, [Option<u8>; MEMORY_ENTRY as usize]> = BTreeMap::new();
    for (address, value) in end.main_memory_words() {
        let offset = address % MEMORY_ENTRY;
        let bytes = entries.entry(address - offset).or_default();
        bytes[offset as usize..][..4].copy_from_slice(&value.to_le_bytes().map(Some));
    }
    entries.into_iter().map(|(address, bytes)| memory_entry(address, &bytes))
}

/// An entry of `spad` or `main`: the bytes from `address` on, `None` for one
/// without a value.
fn memory_entry(address: u32, bytes: &[Option<u8>]) -> String {
    let bytes = bytes.iter().map(|byte| byte.map_or("null".to_string(), |b| b.to_string()));
    object([field("address", address), field("bytes", list(bytes))])
}

/// The instruction that `warp` has just executed as `step`: the threads that
/// executed it, and the new value on each of them of each register it wrote.
fn instruction_entry(step: &Step, warp: &Warp) -> String {
    let mut fields = vec![field("pc", step.pc()), field("threads", list(ids(step.threads())))];
    let effects = step.effects();
    // Which registers an instruction writes is the same for all its threads.
    for (n, effect) in effects.first().map_or(&[][..], |(_, of_one_thread)| of_one_thread).iter().enumerate() {
        let register = match effect {
            Effect::WriteX { rd: 0, .. } => continue,
            Effect::WriteX { rd, .. } => format!("x{rd}"),
            Effect::WriteF { rd, .. } => format!("f{rd}"),
            Effect::AccumulateFflags { .. } | Effect::WriteFflags { .. } => "fflags".to_string(),
        };
        let values = effects.iter().map(|(thread_id, of_thread)| match of_thread[n] {
            Effect::WriteX { value, .. } | Effect::WriteF { value, .. } => value,
            // Not the flags that the instruction raised, but what they made of `fflags`.
            Effect::AccumulateFflags { .. } | Effect::WriteFflags { .. } => {
                warp.thread(*thread_id).fflags().expect("the instruction wrote it") as u32
            }
        });
        fields.push(field(register, list(values)));
    }
    object(fields)
}

/// The IDs of the threads in the mask `threads`, bit t for thread t.
fn ids(threads: u32) -> impl Iterator<Item = usize> {
    (0..THREADS_PER_WARP).filter(move |t| threads >> t & 1 != 0)
}

/// A JSON string. Nothing in an observation needs escaping.
fn string(text: impl Display) -> String {
    format!("\"{text}\"")
}

/// A field of a JSON object.
fn field(name: impl Display, value: impl Display) -> String {
    format!("\"{name}\":{value}")
}

fn object(fields: impl IntoIterator<Item = String>) -> String {
    format!("{{{}}}", Vec::from_iter(fields).join(","))
}

/// A JSON list on one line.
fn list(items: impl IntoIterator<Item = impl Display>) -> String {
    let items: Vec<String> = items.into_iter().map(|item| item.to_string()).collect();
    format!("[{}]", items.join(","))
}

/// A JSON list with a line for each item.
fn lines(items: impl IntoIterator<Item = String>) -> String {
    let items = Vec::from_iter(items);
    if items.is_empty() { "[]".to_string() } else { format!("[\n{}\n]", items.join(",\n")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_space::rom_of;
    use crate::encode::{addi, bne, sig, CSRR_X6_XTHRID};
    use crate::illegal::Illegal;

    const LAST_WARP: usize = WARPS_PER_MACHINE - 1;
    const LAST_THREAD: usize = THREADS_PER_WARP - 1;

    #[test]
    fn an_observation_shows_the_whole_state_and_nothing_that_was_never_written() {
        // Every warp sends signal 5, through x20, and runs out of budget. Only
        // the last thread has written anything else, and only one byte of the
        // scratchpad is written. Main memory holds an input of five words.
        let mut address_space = rom_of(&sig(5));
        let store = address_space.eval_store(0, SCRATCHPAD_BASE + 0x21, 1, 0x0B).unwrap();
        address_space.commit_store(store);
        let mut machine = Machine::new(address_space, 2).with_input(&Vec::from_iter(1..=20));
        machine.warp_mut(LAST_WARP).thread_mut(LAST_THREAD).commit(vec![
            Effect::WriteF { rd: 31, value: 0x8000_0000 },
            Effect::WriteF { rd: 0, value: 0x3F80_0000 },
            Effect::WriteX { rd: 31, value: 0xBEEF },
            Effect::WriteX { rd: 1, value: 0 },
            Effect::WriteFflags { value: 0x10 },
        ]);
        let (_, text) = observe(machine, false);

        let mut signals = [0; SIGNALS_PER_MACHINE];
        signals[5] = WARPS_PER_MACHINE;
        let mut threads = [[r#"{"pc":8,"x20":5}"#; THREADS_PER_WARP]; WARPS_PER_MACHINE];
        threads[LAST_WARP][LAST_THREAD] =
            r#"{"pc":8,"fflags":16,"x1":0,"x20":5,"x31":48879,"f0":1065353216,"f31":2147483648}"#;
        let expected = [
            "{".to_string(),
            r#""termination":"timeout","#.to_string(),
            format!(r#""signals":{},"#, format!("{signals:?}").replace(' ', "")),
            format!(r#""registers":[[{}]],"#, threads.map(|warp| format!("\n{}\n", warp.join(",\n"))).join("],[")),
            r#""spad":["#.to_string(),
            format!(
                r#"{{"address":{},"bytes":[null,11{}]}}"#, SCRATCHPAD_BASE + 0x20, ",null".repeat(14),
            ),
            "],".to_string(),
            r#""main":["#.to_string(),
            r#"{"address":0,"bytes":[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16]},"#.to_string(),
            format!(r#"{{"address":16,"bytes":[17,18,19,20{}]}}"#, ",null".repeat(12)),
            "]\n}\n".to_string(),
        ];
        assert_eq!(text, expected.join("\n"));
    }

    #[test]
    fn an_instruction_is_shown_with_what_it_wrote_on_the_threads_that_executed_it() {
        const CSRRWI_X0_FFLAGS_1: u32 = 0x0010_D073;
        const FMV_W_X_F1_X0: u32 = 0xF000_00D3;
        const FDIV_S_F2_F1_F1: u32 = 0x1810_8153; // 0/0: invalid, 0x10, and the canonical NaN
        const ILLEGAL: u32 = 0;
        let program = [
            CSRRWI_X0_FFLAGS_1, FMV_W_X_F1_X0, FDIV_S_F2_F1_F1, CSRR_X6_XTHRID,
            bne(6, 0, 8), // all but thread 0 skip the next instruction
            addi(5, 0, 7), ILLEGAL,
        ];
        let (_, text) = observe(Machine::new(rom_of(&program), 100), true);

        let everyone = list(0..THREADS_PER_WARP);
        let each = |value: u32| list([value; THREADS_PER_WARP]);
        let warp = lines([
            format!(r#"{{"pc":0,"threads":{everyone},"fflags":{}}}"#, each(1)),
            format!(r#"{{"pc":4,"threads":{everyone},"f1":{}}}"#, each(0)),
            format!(r#"{{"pc":8,"threads":{everyone},"f2":{},"fflags":{}}}"#, each(0x7FC0_0000), each(0x11)),
            format!(r#"{{"pc":12,"threads":{everyone},"x6":{everyone}}}"#),
            format!(r#"{{"pc":16,"threads":{everyone}}}"#),
            r#"{"pc":20,"threads":[0],"x5":[7]}"#.to_string(),
        ]);
        let (_, instructions) = text.split_once("\"instructions\":").unwrap();
        assert_eq!(instructions, format!("{}\n}}\n", list(vec![warp; WARPS_PER_MACHINE])));
    }

    #[test]
    fn an_illegal_act_is_shown_with_the_instructions_it_is_about() {
        let earlier = |warp_id, on| Earlier { warp_id, threads: 0x1, pc: 0xC, on };
        let fields = |violation, with| {
            termination_fields(&Outcome::Illegal { warp_id: 3, threads: 0x7, pc: 0x10, violation, with })
        };
        assert_eq!(fields(Illegal::Race.with_culprit(2), vec![earlier(0, Shared::Word(0x1000_0000))]), [
            r#""termination":"illegal""#,
            concat!(r#""illegal":{"warp":3,"threads":[0,1,2],"pc":16,"thread":2,"rule":"race","with":["#, "\n",
                    r#"{"warp":0,"threads":[0],"pc":12,"word":268435456}"#, "\n]}"),
        ]);
        let sigs = vec![earlier(0, Shared::Signal(5)), earlier(1, Shared::Signal(5))];
        assert_eq!(fields(Illegal::BrokenSplit.into(), sigs), [
            r#""termination":"illegal""#,
            concat!(r#""illegal":{"warp":3,"threads":[0,1,2],"pc":16,"rule":"broken-split","with":["#, "\n",
                    r#"{"warp":0,"threads":[0],"pc":12,"signal":5},"#, "\n",
                    r#"{"warp":1,"threads":[0],"pc":12,"signal":5}"#, "\n]}"),
        ]);
    }
}
