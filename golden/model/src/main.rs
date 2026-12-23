//! `dolunay IMAGE BUDGET` runs a program on the model and prints the
//! observation (CONTRACT.md §4). IMAGE is a flat binary, as
//! `objcopy -O binary` makes, and BUDGET is how many instructions each warp may
//! execute (spec/RACES.md §5.4).
//!
//! It exits as `diff` does: with 0 if the run ended as `all-wdone`, 1 if it
//! ended as `illegal` or `timeout`, and 2 if it could not run or print. So a
//! script does not take a kernel that is illegal for one that works.

use std::io::Write;
use std::process::ExitCode;

use dolunay::address_space::{AddressSpace, ROM_SIZE};
use dolunay::machine::{Machine, Outcome};
use dolunay::observation::observation;
use dolunay::schedule::RoundRobin;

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
    let [path, budget] = arguments else {
        return Err("expected IMAGE BUDGET: a flat binary, and how many instructions each warp may execute".to_string());
    };
    let budget = budget.parse().map_err(|e| format!("the budget {budget:?} is not a number of instructions: {e}"))?;
    let image = std::fs::read(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    if image.len() > ROM_SIZE {
        return Err(format!("{path} has {} bytes, and the code region has room for {ROM_SIZE}", image.len()));
    }

    let machine = Machine::new(AddressSpace::new(image.into()), budget);
    let (outcome, end) = machine.run(&mut RoundRobin::new());
    let text = observation(&outcome, &end);
    std::io::stdout().write_all(text.as_bytes()).map_err(|e| format!("cannot print the observation: {e}"))?;
    Ok(outcome)
}
