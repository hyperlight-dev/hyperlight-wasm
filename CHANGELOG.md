# Changelog

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).


## [Prerelease] - Unreleased

### Added

* Experimental: add the `component_model_async` feature, which turns on Wasmtime's component-model async support in the guest runtime. It enables `wasmtime_latest`. Precompile components for this runtime with `hyperlight-wasm-aot compile --component-model-async`, and build such a runtime with `hyperlight-wasm-aot experimental-build-runtime --component-model-async`. Modules need no flag.
* Experimental: with the `component_model_async` feature, `LoadedWasmSandbox` implements `BlockOn`, so the `block_on` and `run_until` methods of generated component bindings work with it. The work can call guest functions through the handle it gets. A nested `block_on` or `run_until` on the same sandbox returns an error.
* Experimental: with the `component_model_async` feature, `LoadedWasmSandbox` implements `AsyncCallable`, which generated bindings use to call async exports. Its `call_handle` returns a `CallHandle` that starts async calls of guest functions. `block_on` and `run_until` complete them.
* Experimental: with the `component_model_async` feature, components can use `stream<u8>`, `future<T>`, and `async` functions. Streams and futures cross between the host and the component, hosts call async exports through the generated bindings, and async imports call the host's `async fn`s. See `docs/component-model.md` for the limitations.

### Changed

* Use `ValueTuple` for the parameters and results of `call_guest_function`, `register`, and `Registerable::register_host_function`. Tuples and single supported types work as before.
* **Breaking:** Metrics require a recorder compatible with `metrics` 0.25, such as `metrics-exporter-prometheus` 0.19. Applications using only a `metrics` 0.24 recorder silently lose Hyperlight and Hyperlight-Wasm metrics.
* Errors from Wasmtime include their causes. The error of a trap ends with its reason, such as ``wasm trap: wasm `unreachable` instruction executed``, after the backtrace.
* Construct generated component bindings with `<World>Sandbox::new(sb, rt)` instead of a struct literal, and take them apart with `into_parts()`. The wrapper keeps the sandbox in a `SyncOrAsync` enum, so reach it with `wrapped.sb.with_sync(..)`.

### Removed

* Remove the `ParameterValue`, `ReturnValue`, `ReturnType`, `ParameterTuple`, and `SupportedReturnType` re-exports. Use `Value`, `Values`, `ValueType`, and `ValueTuple` instead.

### Fixed

* Fix calling a function that the loaded component does not export, such as a component built for another world. The call returns a `GuestFunctionNotFound` error instead of aborting the guest and poisoning the sandbox.
* Fix a leak of host resources. When a component drops a handle that it owns, the host releases the value too. The guest runtime posts `<instance>#[resource-drop]R`, which generated bindings register. Hosts that use the C API must register it for each resource type `R` that the world imports.

## [v0.18.1] - 2026-12

The 0.18.0 release was published accidentally, and its Cargo packages were yanked. Use 0.18.1 instead.

### Added

* Support .NET Framework 4.7.2 on Windows x64 in `Hyperlight.Wasm`. Build applications with the .NET 8 SDK or later, C# 12, and `PlatformTarget=x64`. (#591)

### Changed

* Update Hyperlight dependencies to 0.20.0. (#589)
* Raise the host minimum Rust version to 1.95. Use Rust 1.95 or later for host builds; repository builds use 1.99.1. (#589)
* Map WIT `char` to `Hyperlight.Component.UnicodeScalar` instead of `System.Text.Rune` in C# bindings. Regenerate bindings and update callers to use `UnicodeScalar`; use its constructor and `Value` property to convert code points. (#589)
* Build the LTS guest runtime with Rust 1.94.1 and the latest Wasmtime guest runtime with nightly-2026-12-08. Each has a pinned `rust-toolchain.toml`. Run `just ensure-guest-toolchains` to install both. Host `RUSTUP_TOOLCHAIN` settings do not override the guest compiler, including for `hyperlight-wasm-aot experimental-build-runtime`. (#565, #589)
* Update non-LTS Wasmtime to 48.0.11. Its guest runtime requires Rust nightly until Rust 1.101 is released in January 2027. Update LTS Wasmtime to 36.0.24. (#565, #592)
* Use cargo-hyperlight 0.1.16 from crates.io instead of a Git revision.
* Support the upstream `x86_64-unknown-hyperlight` and `aarch64-unknown-hyperlight` AOT targets when building with `cargo hyperlight` and the `wasmtime_latest` feature. (#581)
* Build Rust component examples with Cargo and wit-bindgen instead of cargo-component. (#582)
* Support .NET 8 and later in `Hyperlight.Wasm` and `Hyperlight.Wasm.Build`, including binding generation with the .NET 8 SDK and C# 12. (#586)

### Removed

* Remove the `print_debug` Cargo feature. Remove it from dependency feature lists and build commands. For code that used core's `hyperlight_host::debug!`, use `tracing::debug!` instead. (#589)

### Fixed

* Fix Wasmtime version reporting when the AOT compiler runs outside the source checkout. (#579)
* Fix AOT CLI identification of precompiled components, including those built for targets the CLI cannot load. (#595)

## [NuGet 0.17.1-preview] - Unreleased

This is a .NET-only patch. The native libraries, guest runtime and `hyperlight-wasm-aot` remain at hyperlight-wasm 0.17.0; no Cargo crates are republished.

### Changed

* Support .NET 8 and later in `Hyperlight.Wasm` and `Hyperlight.Wasm.Build`, including binding generation with the .NET 8 SDK and C# 12.

## [v0.17.0] - 2026-11

### Added

* Add `SandboxBuilder::with_interrupt_vcpu_sigrtmin_offset` to change the signal that interrupts a guest on Linux. (#564)
* Experimental: add the `experimental_runtime_file` feature, with `SandboxBuilder::with_runtime_file` to load the guest runtime from a file. (#564)
* Experimental: add the `hyperlight-wasm-capi` crate, a C API that calls component functions with arguments and results in Hyperlight's component wire format. It is not published. (#564)
* Experimental: add the `Hyperlight.Wasm` and `Hyperlight.Wasm.Build` .NET packages, which run components from .NET with typed C# bindings generated from WIT at build time. See `dotnet/README.md`. They are published to NuGet as prereleases for linux-x64, win-x64 and osx-arm64. (#564, #575)
* Experimental: add `hyperlight-wasm-aot experimental-build-runtime`, which builds a guest runtime for a WIT world. `Hyperlight.Wasm.Build` runs it for `HyperlightWit` items with `Runtime` set, and precompiles `HyperlightComponent` items. `HyperlightWasmtimeVersion` selects the Wasmtime version for both. (#574)
* Accept a `.wit` file or a directory of `.wit` files in `WIT_WORLD` when building the guest runtime. `host_bindgen!()` without arguments still needs a wasm-encoded package. (#574)

### Changed

* Update Hyperlight dependencies to 0.19.0. (#572)
* Change component function names to `<instance>#<function>`. Generate host bindings with `hyperlight-component-macro` 0.19. (#572)

### Removed

* Remove `SandboxBuilder::with_guest_heap_size`. The guest heap uses scratch memory, so size it with `with_guest_scratch_size`. (#572)

### Fixed

* Fix the aarch64 guest runtime's instruction cache synchronization, which could make guests fail on KVM. (#578)

## [v0.16.0] - 2026-11

### Added

* Add `Snapshot::save`, `Snapshot::load` and `Snapshot::checked_load` to save snapshots to disk and load them in another process. (#566)
* Add `SandboxBuilder::from_snapshot` to create a sandbox from a snapshot. (#566)
* Add `WasmSandbox::snapshot` and `WasmSandbox::restore`. (#566)
* Add `SandboxBuilder` setters for the host-to-guest and guest-to-host buffers: `with_h2g_pool_pages`, `with_h2g_queue_size`, `with_h2g_buffer_size` and their `g2h` counterparts. (#561)
* Support `Vec<Bytes>` arguments and results in module guest and host function calls. (#561)
* Support aarch64 hosts and AOT compilation of aarch64 guests. (#562)

### Changed

* Update Hyperlight dependencies to 0.18.0. (#561)
* Change `LoadedWasmSandbox::snapshot`, `LoadedWasmSandbox::restore` and `WasmSandbox::load_from_snapshot` to use `Snapshot<LoadedWasmSandbox>` instead of `Arc<Snapshot>`. (#566)
* Make `unload_module` return to the snapshot's runtime state after `LoadedWasmSandbox::restore` or `WasmSandbox::load_from_snapshot`. (#566)
* Count sandboxes created from snapshots in `sandbox_loads_total`. (#566)

### Deprecated

* Deprecate `SandboxBuilder::with_guest_input_buffer_size` and `SandboxBuilder::with_guest_output_buffer_size`. Use the `h2g` and `g2h` setters. (#561)

### Fixed

* Fix a native build embedding the Pulley runtime after a Pulley build. (#551)

## [v0.15.0] - 2026-08

### Changed

- Adapted component macro generation to the latest `hyperlight-component-util` APIs. (#520)
- Replaced the deprecated sandbox poison check with the current sandbox status API. (#520)
- Added support for selecting either the latest or LTS Wasmtime runtime, defaulting to LTS. (#301)

## [v0.14.0] - 2026-04

### Changed

- **BREAKING CHANGE:** Removed `SandboxBuilder::with_function_definition_size`. Host function definitions are now pushed to the guest at runtime load time instead of using a separate memory region. (#388)

### Added
- Added support for selecting a specific world from WIT files with multiple worlds using the `WIT_WORLD_NAME` environment variable (#202)
- Added `WasmSandbox::load_from_snapshot()` to create a loaded sandbox by restoring a snapshot taken from a `LoadedWasmSandbox`. (#437)
- Implemented Wasmtime memory image APIs by copying VA mappings and converting writable pages to CoW mappings. (#437)

## [v0.12.0] - 2025-12

### Added
- Added support for poisoned sandboxes. A poisoned sandbox is one that has encountered a fatal error during a previous execution. Once poisoned, any further attempts to use the sandbox will result in an error, preventing undefined behavior. To recover from a poisoned state, a new sandbox instance must be created, or the sandbox must be restored from a previously taken snapshot.

### Fixed
- Fixes Floating Point rounding issue, and uses cargo hyperlight for building wasm_runtime (#166)

### Changed
- Make sure hosts don't need hyperlight-host dependency (#291)

## v0.11.0 - 2025-11-20
- Add guest tracing support

## [v0.8.0] - 2025-08-13

### Added
- Added support for taking snapshots of memory using `LoadedWasmSandbox::snapshot`. A snapshot can be used to restore the memory state of the LoadedWasmSandbox to a specific point in time, using `LoadedWasmSandbox::restore`.

### Changed
- **BREAKING CHANGE:** `LoadedWasmSandbox::call_guest_function` no longer resets sandbox memory after the guest function call. If this old behavior is desired, manually call `LoadedWasmSandbox::snapshot` to take a snapshot of memory before calling guest function, and use `LoadedWasmSandbox::restore` after invoking the function.
- Updated to wasmtime v35.0.0

## [v0.7.0] - 2054-07-03

The Initial Hyperlight-wasm Release 🎉 


[Prerelease]: <https://github.com/hyperlight-dev/hyperlight-wasm/compare/v0.18.1...HEAD>
[v0.18.1]: <https://github.com/hyperlight-dev/hyperlight-wasm/compare/v0.17.0...v0.18.1>
[v0.17.0]: <https://github.com/hyperlight-dev/hyperlight-wasm/compare/v0.16.0...v0.17.0>
[v0.16.0]: <https://github.com/hyperlight-dev/hyperlight-wasm/compare/v0.15.0...v0.16.0>
[v0.15.0]: <https://github.com/hyperlight-dev/hyperlight-wasm/compare/v0.14.0...v0.15.0>
[v0.14.0]: <https://github.com/hyperlight-dev/hyperlight-wasm/compare/v0.12.0...v0.14.0>
[v0.12.0]: <https://github.com/hyperlight-dev/hyperlight-wasm/compare/v0.11.0...v0.12.0>
[v0.11.0]: <https://github.com/hyperlight-dev/hyperlight-wasm/compare/v0.10.0...v0.11.0>
[v0.10.0]: <https://github.com/hyperlight-dev/hyperlight-wasm/compare/v0.9.0...v0.10.0>
[v0.9.0]: <https://github.com/hyperlight-dev/hyperlight-wasm/compare/v0.8.0...v0.9.0>
[v0.8.0]: <https://github.com/hyperlight-dev/hyperlight-wasm/compare/v0.7.0...v0.8.0>
[v0.7.0]: <https://github.com/hyperlight-dev/hyperlight-wasm/releases/tag/v0.7.0>
