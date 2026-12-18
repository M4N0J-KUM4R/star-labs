//! The committed SDL is the mounted schema's OWN SDL, and the walker agrees
//! with the manifest.
//!
//! The operation walker (`tools/check_operation.py`) reads the committed SDL
//! as its source of truth. If the committed copy drifts from the schema the
//! port actually serves, the walker starts reporting gaps that are not there
//! — or missing gaps that are — and the manifest's verdicts stop being
//! checkable.
//!
//! So the committed copy is checked against the live schema here, and the
//! walker's answer is checked against the manifest's verdicts: every
//! operation the manifest records as PASS, and that the probe measured the
//! mounted schema answering, must have no field the schema does not have.

use std::path::PathBuf;
use std::process::Command;

/// The committed copy. The first line is a header with the byte count; the
/// SDL is everything after it.
const COMMITTED: &str = include_str!("../tools/mounted_schema.graphql");

/// The SDL of the schema the HTTP handler serves.
fn mounted_sdl() -> String {
    star_graphql::sdl()
}

/// The committed copy's SDL, without the header line.
fn committed_sdl() -> &'static str {
    COMMITTED
        .split_once('\n')
        .map(|(_, rest)| rest)
        .unwrap_or(COMMITTED)
}

#[test]
fn the_committed_sdl_is_the_mounted_schemas_own_sdl() {
    let live = mounted_sdl();
    // The trailing newline is not compared: the dump writes one so the file
    // is well formed, and whether the schema builder ends its SDL with a
    // newline is not a schema difference.
    assert_eq!(
        committed_sdl().trim_end(),
        live.trim_end(),
        "the committed SDL is not the mounted schema's own SDL: regenerate it \
         from the probe's log (tests/manifest_verdict_probe.rs prints it \
         between the MOUNTED SCHEMA SDL markers) and commit it byte for byte"
    );
}

#[test]
fn every_pass_operation_has_no_gap_in_the_mounted_schema() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let tools = manifest_dir.join("tools");
    let manifest = manifest_dir.join("operations.manifest.json");

    // The walker is a Python tool. A runner without python3 cannot run it,
    // and a missing interpreter is not a schema disagreement — the check
    // below says so rather than passing silently.
    let python = ["python3", "python"].into_iter().find_map(|bin| {
        let ok = Command::new(bin)
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ok {
            Some(bin.to_string())
        } else {
            None
        }
    });
    let Some(python) = python else {
        println!("SKIP: no python3 on this runner, so the walker cannot be run");
        return;
    };

    let output = Command::new(&python)
        .arg(tools.join("check_operation.py"))
        .arg("--manifest-check")
        .arg(&manifest)
        .current_dir(&tools)
        .output()
        .expect("run the operation walker");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the walker and the manifest disagree:\n{stdout}\n{stderr}"
    );
    // The check must have WALKED the operations, not skipped them.
    assert!(
        stdout.contains("PASS operation(s) walked against the mounted schema"),
        "the walker did not report what it walked:\n{stdout}"
    );
}
