//! The `dolunay` command, run as a script would run it.

use std::path::{Path, PathBuf};
use std::process::Command;

use dolunay::geometry::MAIN_MEMORY_SIZE;

const WDONE: u32 = 0x0000000B; // spec/ISA.md §4

/// The exit status of `dolunay` with `arguments`, and what it printed.
fn dolunay(arguments: &[&str]) -> (Option<i32>, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_dolunay")).args(arguments).output().unwrap();
    (output.status.code(), String::from_utf8(output.stdout).unwrap())
}

/// A file with `bytes` in it, in Cargo's directory for the files of tests.
fn file(name: &str, bytes: &[u8]) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

/// A file with the program `words` in it.
fn image(name: &str, words: &[u32]) -> PathBuf {
    file(name, &Vec::from_iter(words.iter().flat_map(|w| w.to_le_bytes())))
}

#[test]
fn the_exit_status_says_how_the_run_ended() {
    const J_SELF: u32 = 0x0000006F; // jal x0, 0

    for (name, words, status, termination) in [
        ("wdone.bin", &[WDONE][..], 0, "all-wdone"),
        ("spin.bin", &[J_SELF], 1, "timeout"),
        // The first fetch is past the image's end.
        ("empty.bin", &[], 1, "illegal"),
    ] {
        let (code, observation) = dolunay(&[image(name, words).to_str().unwrap(), "10"]);
        assert_eq!(code, Some(status), "{name}");
        assert!(observation.contains(&format!("\"termination\":\"{termination}\"")), "{name}: {observation}");
    }

    let wdone = image("wdone.bin", &[WDONE]);
    let too_large = image("too-large.bin", &[WDONE; 100_000]);
    let part_of_a_word = file("part-of-a-word.bin", &[1, 2, 3, 4, 5]);
    let too_large_input = file("too-large-input.bin", &vec![0; MAIN_MEMORY_SIZE + 4]);
    let [wdone, too_large, part_of_a_word, too_large_input] =
        [&wdone, &too_large, &part_of_a_word, &too_large_input].map(|path| path.to_str().unwrap());
    for arguments in [
        &[wdone][..], &[wdone, "ten"], &["no-such-file.bin", "10"], &[too_large, "10"], &[wdone, "10", "--all"],
        &[wdone, "10", part_of_a_word], &[wdone, "10", too_large_input],
    ] {
        assert_eq!(dolunay(arguments), (Some(2), String::new()), "{arguments:?}");
    }
}

#[test]
fn main_memory_holds_the_input() {
    let (image, input) = (image("takes-input.bin", &[WDONE]), file("input.bin", &[1, 2, 3, 4]));
    let (image, input) = (image.to_str().unwrap(), input.to_str().unwrap());
    for arguments in [&[image, "10", input][..], &[image, "10", input, "--instructions"]] {
        let (code, observation) = dolunay(arguments);
        assert_eq!(code, Some(0), "{arguments:?}");
        assert!(observation.contains("\"main\":[\n{\"address\":0,\"bytes\":[1,2,3,4,null"), "{arguments:?}: {observation}");
    }
}
