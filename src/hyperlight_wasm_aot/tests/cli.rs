// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 The Hyperlight Authors.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Mutex, MutexGuard};

use tempfile::TempDir;

const COMPONENT: &str = r#"
    (component
        (core module $m
            (func (export "answer") (result i32) i32.const 42))
        (core instance $i (instantiate $m))
        (func (export "answer") (result u32)
            (canon lift (core func $i "answer"))))
"#;

fn standalone_cli() -> (MutexGuard<'static, ()>, TempDir, PathBuf) {
    // A concurrent spawn can inherit another test's writable executable.
    // Hold the lock through copying and every child process in the test.
    static CLI_LOCK: Mutex<()> = Mutex::new(());
    let guard = CLI_LOCK.lock().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let executable = directory.path().join(format!(
        "hyperlight-wasm-aot{}",
        std::env::consts::EXE_SUFFIX
    ));
    fs::copy(env!("CARGO_BIN_EXE_hyperlight-wasm-aot"), &executable).unwrap();
    (guard, directory, executable)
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
    let (_guard, directory, executable) = standalone_cli();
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

#[test]
fn standalone_cli_checks_native_and_pulley_artifacts() {
    let (_guard, directory, executable) = standalone_cli();
    let directory = directory.path();
    let metadata = cargo_metadata::MetadataCommand::new()
        .manifest_path(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .exec()
        .unwrap();
    let package = &metadata.resolve.as_ref().unwrap()[&metadata.root_package().unwrap().id];

    for (channel, dependency) in [("lts", "wasmtime_lts"), ("latest", "wasmtime")] {
        let dependency = package
            .deps
            .iter()
            .find(|dep| dep.name == dependency)
            .unwrap();
        let version = metadata[&dependency.pkg].version.to_string();
        for component in [false, true] {
            let wasm = if component {
                COMPONENT
            } else {
                "(module (func (export \"answer\") (result i32) i32.const 42))"
            };
            fs::write(directory.join("input.wasm"), wat::parse_str(wasm).unwrap()).unwrap();

            for pulley in [false, true] {
                for debug in [false, true] {
                    let mut args = vec![
                        "compile",
                        "--wasmtime-version",
                        channel,
                        "input.wasm",
                        "output.aot",
                    ];
                    if component {
                        args.push("--component");
                    }
                    if pulley {
                        args.push("--pulley");
                    }
                    if debug {
                        args.push("--debug");
                    }
                    run(directory, &executable, &args);

                    let mut args = vec![
                        "check-wasmtime-version",
                        "--wasmtime-version",
                        channel,
                        "output.aot",
                    ];
                    if debug {
                        args.push("--debug");
                    }
                    let output = run(directory, &executable, &args);
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    let description = if component {
                        "The file is an AOT compiled Wasmtime component"
                    } else {
                        "The file is a valid AOT compiled Wasmtime module"
                    };
                    assert!(
                        stdout.contains(description),
                        "{channel}, pulley={pulley}, debug={debug}: {output:?}"
                    );
                    // Native Hyperlight modules need not be loadable by the host.
                    if !component && pulley {
                        assert!(
                            stdout.contains(&format!("version compatible with: {version}")),
                            "{channel}, debug={debug}: {output:?}"
                        );
                        assert!(output.stderr.is_empty(), "{output:?}");
                    }
                    if component {
                        assert!(output.stderr.is_empty(), "{output:?}");
                    }
                }
            }
        }
    }
}

fn identifies_foreign_component(channel: &str) {
    let (_guard, directory, executable) = standalone_cli();
    let directory = directory.path();
    let wasm = wat::parse_str(COMPONENT).unwrap();
    // Pulley32 is a real foreign artifact that this CLI cannot compile or load.
    let bytes = match channel {
        "lts" => {
            let mut config = wasmtime_lts::Config::new();
            config.target("pulley32").unwrap();
            wasmtime_lts::Engine::new(&config)
                .unwrap()
                .precompile_component(&wasm)
                .unwrap()
        }
        "latest" => {
            let mut config = wasmtime::Config::new();
            config.target("pulley32").unwrap();
            wasmtime::Engine::new(&config)
                .unwrap()
                .precompile_component(&wasm)
                .unwrap()
        }
        _ => unreachable!(),
    };
    fs::write(directory.join("foreign.aot"), bytes).unwrap();

    for inspector in ["lts", "latest"] {
        let output = run(
            directory,
            &executable,
            &[
                "check-wasmtime-version",
                "--wasmtime-version",
                inspector,
                "foreign.aot",
            ],
        );
        assert!(
            String::from_utf8_lossy(&output.stdout)
                .contains("The file is an AOT compiled Wasmtime component"),
            "{channel}, inspected by {inspector}: {output:?}"
        );
        assert!(output.stderr.is_empty(), "{output:?}");
    }
}

#[test]
fn identifies_foreign_lts_components_without_loading_them() {
    identifies_foreign_component("lts");
}

#[test]
fn identifies_foreign_latest_components_without_loading_them() {
    identifies_foreign_component("latest");
}

/// Returns a host engine for `pulley64` artifacts, with concurrency support set like the guest
/// runtime's engine.
fn pulley_engine(concurrency_support: bool) -> wasmtime::Engine {
    let mut config = wasmtime::Config::new();
    config.target("pulley64").unwrap();
    config.concurrency_support(concurrency_support);
    wasmtime::Engine::new(&config).unwrap()
}

/// A component compiled with `--component-model-async` loads in an engine with concurrency
/// support, like a runtime built with `component_model_async`.
#[test]
fn compiles_components_with_component_model_async() {
    let (_guard, directory, executable) = standalone_cli();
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
            "--pulley",
            "--wasmtime-version",
            "latest",
            "--component-model-async",
            "component.wasm",
            "component.aot",
        ],
    );

    let bytes = fs::read(directory.join("component.aot")).unwrap();
    unsafe { wasmtime::component::Component::deserialize(&pulley_engine(true), bytes) }.unwrap();
}

/// Without `--component-model-async`, a component loads in an engine without concurrency
/// support, like a runtime built without `component_model_async`. Wasmtime defaults the
/// setting from a Cargo feature that this tool enables, so this checks that it is set.
#[test]
fn compiles_components_without_component_model_async() {
    let (_guard, directory, executable) = standalone_cli();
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
            "--pulley",
            "--wasmtime-version",
            "latest",
            "component.wasm",
            "component.aot",
        ],
    );

    let bytes = fs::read(directory.join("component.aot")).unwrap();
    unsafe { wasmtime::component::Component::deserialize(&pulley_engine(false), bytes) }.unwrap();
}

/// Wasmtime LTS has no component-model async support, so the flag needs the latest version.
#[test]
fn rejects_component_model_async_with_lts() {
    let (_guard, directory, executable) = standalone_cli();
    let directory = directory.path();
    fs::write(
        directory.join("component.wasm"),
        wat::parse_str(COMPONENT).unwrap(),
    )
    .unwrap();

    let output = Command::new(&executable)
        .current_dir(directory)
        .args([
            "compile",
            "--component",
            "--wasmtime-version",
            "lts",
            "--component-model-async",
            "component.wasm",
            "component.aot",
        ])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("--component-model-async needs --wasmtime-version latest"),
        "{output:?}"
    );
    assert!(!directory.join("component.aot").exists(), "{output:?}");
}

#[test]
fn rejects_invalid_artifacts() {
    let (_guard, directory, executable) = standalone_cli();
    fs::write(directory.path().join("invalid.aot"), b"not an AOT artifact").unwrap();
    for channel in ["lts", "latest"] {
        let output = Command::new(&executable)
            .current_dir(directory.path())
            .args([
                "check-wasmtime-version",
                "--wasmtime-version",
                channel,
                "invalid.aot",
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("Error -"),
            "{output:?}"
        );
    }
}
