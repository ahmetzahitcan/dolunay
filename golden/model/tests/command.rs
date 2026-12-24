//! The `dolunay` command, run as a script would run it.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The exit status of `dolunay` with `arguments`, and what it printed.
fn dolunay(arguments: &[&str]) -> (Option<i32>, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_dolunay")).args(arguments).output().unwrap();
    (output.status.code(), String::from_utf8(output.stdout).unwrap())
}

/// A file with `words` in it, in Cargo's directory for the files of tests.
fn image(name: &str, words: &[u32]) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn the_exit_status_says_how_the_run_ended() {
    const WDONE: u32 = 0x0000000B; // spec/ISA.md §4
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
    let (wdone, too_large) = (wdone.to_str().unwrap(), too_large.to_str().unwrap());
    for arguments in [
        &[wdone][..], &[wdone, "ten"], &["no-such-file.bin", "10"], &[too_large, "10"], &[wdone, "10", "--all"],
    ] {
        assert_eq!(dolunay(arguments), (Some(2), String::new()), "{arguments:?}");
    }
}
