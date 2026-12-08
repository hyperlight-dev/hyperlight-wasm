// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The Hyperlight Authors.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;

const COMPONENT: &str = r#"
    (component
        (core module $m
            (func (export "answer") (result i32) i32.const 42))
        (core instance $i (instantiate $m))
        (func (export "answer") (result u32)
            (canon lift (core func $i "answer"))))
"#;

fn standalone_cli() -> (TempDir, PathBuf) {
    let directory = tempfile::tempdir().unwrap();
    let executable = directory.path().join(format!(
        "hyperlight-wasm-aot{}",
        std::env::consts::EXE_SUFFIX
    ));
    fs::copy(env!("CARGO_BIN_EXE_hyperlight-wasm-aot"), &executable).unwrap();
    (directory, executable)
}

fn run(directory: &Path, executable: &Path, args: &[&str]) -> Output {
    let output = Command::new(executable)
        .current_dir(directory)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?} failed: {}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn component_identification_uses_stdout(channel: &str) {
    let (directory, executable) = standalone_cli();
    let directory = directory.path();
    fs::write(
        directory.join("component.wasm"),
        wat::parse_str(COMPONENT).unwrap(),
    )
    .unwrap();

    run(
        directory,
        &executable,
        &[
            "compile",
            "--component",
            "--wasmtime-version",
            channel,
            "component.wasm",
            "component.aot",
        ],
    );
    let output = run(
        directory,
        &executable,
        &[
            "check-wasmtime-version",
            "--wasmtime-version",
            channel,
            "component.aot",
        ],
    );
    assert!(
        String::from_utf8_lossy(&output.stdout)
            .contains("The file is an AOT compiled Wasmtime component"),
        "{channel}: {output:?}"
    );
    assert!(output.stderr.is_empty(), "{channel}: {output:?}");
}

#[test]
fn lts_component_identification_uses_stdout() {
    component_identification_uses_stdout("lts");
}

#[test]
fn latest_component_identification_uses_stdout() {
    component_identification_uses_stdout("latest");
}
