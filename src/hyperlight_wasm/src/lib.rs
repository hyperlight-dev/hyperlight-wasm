/*
Copyright 2024 The Hyperlight Authors.

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
*/

#![deny(dead_code, missing_docs, unused_mut)]
//! This crate provides a Hyperlight implementation for WebAssembly (Wasm) guest code.

// Generated component bindings in tests use `alloc` paths.
#[cfg(all(test, component))]
extern crate alloc;

/// provides details about the build
pub mod build_info;
#[cfg(feature = "experimental_runtime_file")]
mod runtime_metadata;
mod sandbox;

use build_info::BuildInfo;
pub use sandbox::loaded_wasm_sandbox::LoadedWasmSandbox;
pub use sandbox::proto_wasm_sandbox::ProtoWasmSandbox;
pub use sandbox::sandbox_builder::SandboxBuilder;
pub use sandbox::wasm_sandbox::WasmSandbox;

// Re-export types from hyperlight-host so consumers don't need to depend on it directly

/// The container to store the value of a single parameter to a guest
/// function.
pub type ParameterValue = hyperlight_host::func::ParameterValue;
/// The container to store the return value from a guest function call.
pub type ReturnValue = hyperlight_host::func::ReturnValue;
/// The type of the return value from a guest function call.
pub type ReturnType = hyperlight_host::func::ReturnType;
/// The Result of a function call
pub type Result<T> = hyperlight_host::Result<T>;

/// The error type for Hyperlight operations
pub use hyperlight_host::HyperlightError;
/// A host function that can be registered with a sandbox
pub use hyperlight_host::func::HostFunction;
/// Trait bound for parameter tuples passed to guest/host functions
pub use hyperlight_host::func::ParameterTuple;
/// Trait for types that can register host functions
pub use hyperlight_host::func::Registerable;
/// Trait bound for return types from guest/host functions
pub use hyperlight_host::func::SupportedReturnType;
/// Handle for interrupting guest execution
pub use hyperlight_host::hypervisor::InterruptHandle;
/// Check if there is a hypervisor present
pub use hyperlight_host::is_hypervisor_present;
/// Create a generic HyperlightError
pub use hyperlight_host::new_error;
/// The lifecycle state of a sandbox.
pub use hyperlight_host::sandbox::SandboxStatus;
/// OCI Image Layout reference types used by [`Snapshot::save`] /
/// [`Snapshot::load`] to identify snapshots inside an OCI Image Layout
/// directory. Re-exported here so downstream crates do not need a
/// direct dependency on `hyperlight-host`.
pub use hyperlight_host::sandbox::snapshot::{OciDigest, OciReference, OciTag};
pub use sandbox::sandbox_builder::{NewSandbox, SnapshotSource};
pub use sandbox::snapshot::{Snapshot, SnapshotTarget};

/// Get the build information for this version of hyperlight-wasm
pub fn get_build_info() -> BuildInfo {
    BuildInfo::get()
}
/// Get the wasmtime version used by this version of hyperlight-wasm
pub fn get_wasmtime_version() -> &'static str {
    BuildInfo::get_wasmtime_version()
}

#[cfg(test)]
mod tests {
    use std::env;

    #[cfg(not(feature = "wasmtime_latest"))]
    #[test]
    fn test_lts_runtime_uses_stable_rust() {
        let compiler = b"rustc version 1.94.1 ";
        assert!(
            super::sandbox::WASM_RUNTIME
                .windows(compiler.len())
                .any(|bytes| bytes == compiler),
            "the LTS guest runtime must be built with Rust 1.94.1"
        );
    }

    // Test that the build info is correct
    #[test]
    fn test_build_info() {
        let build_info = super::get_build_info();
        // calculate the blake3 hash of the hyperlight-wasm-runtime binary
        let wasm_runtime_hash = blake3::hash(&super::sandbox::WASM_RUNTIME);
        // check that the build info hash matches the hyperlight-wasm-runtime hash
        assert_eq!(
            build_info.wasm_runtime_blake3_hash,
            &wasm_runtime_hash.to_string()
        );
        assert_eq!(build_info.package_version, env!("CARGO_PKG_VERSION"));
    }
    // Test that the wasmtime version is correct
    #[test]
    fn test_wasmtime_version() {
        let wasmtime_version = super::get_wasmtime_version();
        // get the wasmtime version from the hyperlight-wasm-runtime binary's Cargo.toml

        let manifest_path = env!("CARGO_MANIFEST_PATH");
        let output = std::process::Command::new("cargo")
            .arg("metadata")
            .arg("--manifest-path")
            .arg(manifest_path)
            .arg("--format-version=1")
            .output()
            .expect("Failed to get cargo metadata");

        #[derive(serde::Deserialize)]
        struct CargoMetadata {
            packages: Vec<CargoPackage>,
        }

        #[derive(serde::Deserialize)]
        struct CargoPackage {
            name: String,
            manifest_path: std::path::PathBuf,
        }

        let metadata: CargoMetadata =
            serde_json::from_slice(&output.stdout).expect("Failed to parse cargo metadata");

        // find the package entry for hyperlight-wasm-runtime and get its manifest_path
        let hyperlight_wasm_runtime = metadata
            .packages
            .into_iter()
            .find(|pkg| pkg.name == "hyperlight-wasm-runtime")
            .expect("hyperlight-wasm-runtime crate not found in cargo metadata");

        let cargo_toml_path = hyperlight_wasm_runtime.manifest_path;
        let cargo_toml_content =
            std::fs::read_to_string(cargo_toml_path).expect("Failed to read Cargo.toml");
        let cargo_toml: toml::Value =
            toml::from_str(&cargo_toml_content).expect("Failed to parse Cargo.toml");
        // LTS is the default; wasmtime_latest opts into the latest dependency.
        let dep_key = if cfg!(feature = "wasmtime_latest") {
            "wasmtime"
        } else {
            "wasmtime_lts"
        };
        let wasmtime_version_requirement = cargo_toml
            .get("target")
            .and_then(|deps| deps.get("cfg(hyperlight)"))
            .and_then(|cfg| cfg.get("dependencies"))
            .and_then(|deps| deps.get(dep_key))
            .and_then(|wasmtime| wasmtime.get("version"))
            .and_then(|version| version.as_str())
            .expect("Failed to find wasmtime version in Cargo.toml");
        let wasmtime_version =
            semver::Version::parse(wasmtime_version).expect("Failed to parse Wasmtime version");
        let wasmtime_version_requirement = semver::VersionReq::parse(wasmtime_version_requirement)
            .expect("Failed to parse Wasmtime version requirement");
        assert!(
            wasmtime_version_requirement.matches(&wasmtime_version),
            "Wasmtime version {wasmtime_version} does not satisfy manifest requirement {wasmtime_version_requirement}"
        );
    }
}
