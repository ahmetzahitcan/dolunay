//! `dolunay IMAGE BUDGET [INPUT] [--instructions]` runs a program on the model
//! and prints the observation (CONTRACT.md §4). IMAGE is a flat binary, as
//! `objcopy -O binary` makes, and BUDGET is how many instructions each warp may
//! execute (spec/RACES.md §5.4). INPUT is a file of whole words, which main
//! memory holds from address 0 (spec/MEMORY.md §2). With `--instructions`, the
//! observation shows what each instruction wrote.
//!
//! It exits as `diff` does: with 0 if the run ended as `all-wdone`, 1 if it
//! ended as `illegal` or `timeout`, and 2 if it could not run or print. So a
//! script does not take a kernel that is illegal for one that works.

use std::io::Write;
use std::process::ExitCode;

use dolunay::address_space::{AddressSpace, ROM_SIZE};
use dolunay::geometry::MAIN_MEMORY_SIZE;
use dolunay::machine::{Machine, Outcome};
use dolunay::observation::observe;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match run(&arguments) {
        Ok(Outcome::AllWdone) => ExitCode::SUCCESS,
        Ok(Outcome::Illegal { .. } | Outcome::Timeout) => ExitCode::from(1),
        Err(problem) => {
            eprintln!("dolunay: {problem}");
            ExitCode::from(2)
        }
    }
}

/// Runs the image and prints the observation, or says why it could not.
fn run(arguments: &[String]) -> Result<Outcome, String> {
    let (arguments, with_instructions) = match arguments {
        [others @ .., option] if option == "--instructions" => (others, true),
        _ => (arguments, false),
    };
    let (path, budget, input_path) = match arguments {
        [path, budget] => (path, budget, None),
        [path, budget, input_path] => (path, budget, Some(input_path)),
        _ => return Err("expected IMAGE BUDGET [INPUT] [--instructions]: a flat binary, how many instructions \
                         each warp may execute, a file for main memory to hold, and whether to show what each \
                         instruction wrote".to_string()),
    };
    let budget = budget.parse().map_err(|e| format!("the budget {budget:?} is not a number of instructions: {e}"))?;
    let image = std::fs::read(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    if image.len() > ROM_SIZE {
        return Err(format!("{path} has {} bytes, and the code region has room for {ROM_SIZE}", image.len()));
    }

    let mut machine = Machine::new(AddressSpace::new(image.into()), budget);
    if let Some(path) = input_path {
        let input = std::fs::read(path).map_err(|e| format!("cannot read {path}: {e}"))?;
        if !input.len().is_multiple_of(4) {
            return Err(format!("{path} has {} bytes, and an input is whole words of 4", input.len()));
        }
        if input.len() > MAIN_MEMORY_SIZE {
            return Err(format!("{path} has {} bytes, and main memory has room for {MAIN_MEMORY_SIZE}", input.len()));
        }
        machine = machine.with_input(&input);
    }
    let (outcome, text) = observe(machine, with_instructions);
    std::io::stdout().write_all(text.as_bytes()).map_err(|e| format!("cannot print the observation: {e}"))?;
    Ok(outcome)
}
