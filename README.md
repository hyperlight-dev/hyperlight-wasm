<div align="center">
    <h1>Hyperlight Wasm</h1>
    <img src="https://raw.githubusercontent.com/hyperlight-dev/hyperlight/refs/heads/main/docs/assets/hyperlight-logo.png" width="150px" alt="hyperlight logo"/>
    <p>
        Run WebAssembly components and modules inside lightweight, hypervisor-isolated micro VMs.<br>
        Part of <a href="https://github.com/hyperlight-dev/hyperlight">Hyperlight</a>, a <a href="https://www.cncf.io/projects/hyperlight/">Cloud Native Computing Foundation</a> sandbox project.
    </p>
</div>

> Status: Hyperlight and Hyperlight Wasm are pre-1.0. The API may change between releases, and upgrading may require code changes.

Hyperlight Wasm embeds [Wasmtime](https://wasmtime.dev/) inside a [Hyperlight](https://github.com/hyperlight-dev/hyperlight) micro VM so you can run untrusted or third-party WebAssembly code with hardware-backed isolation, millisecond startup, and microsecond-scale function calls. You embed it as a library in your application, precompile your WebAssembly component or module, and call guest functions across the VM boundary.

* Runs ahead-of-time compiled WebAssembly Component Model (Preview 2) components and core modules on Wasmtime inside a Hyperlight micro VM
* Runs with no guest kernel or OS in the VM
* Host and guest communicate through WIT-generated component bindings or typed function calls
* Sandboxed by default with no access to the host filesystem, network, or environment unless exposed through host functions
* Snapshot and restore support resets VM state between calls to reuse sandboxes

## Why Hyperlight Wasm?

While WebAssembly on its own provides a strong software sandbox, running Wasmtime inside a Hyperlight micro VM adds a hardware-enforced hypervisor boundary for defense in depth. Even if a guest exploits a vulnerability in the WebAssembly runtime to gain arbitrary code execution, it remains confined to the VM. Use it for untrusted WebAssembly workloads that need both low latency and VM-level isolation. For a deeper dive, see the [WasmCon talk](https://www.youtube.com/watch?v=jwta07eFEJE).

## Example

Define the host and guest interface in WIT (`greeter.wit`):

```wit
package example:greeter;

interface host {
    prefix: func() -> string;
}

interface greeter {
    greet: func(name: string) -> string;
}

world greeter-world {
    import host;
    export greeter;
}
```

Guest (Rust component) implements the exported interface and calls the host import:

```rust
impl Guest for Component {
    fn greet(name: String) -> String {
        let prefix = host::prefix();
        format!("{prefix} {name}!")
    }
}
```

Build the guest runtime for that WIT world and precompile the component:

```console
WIT_WORLD=/path/to/greeter.wit cargo build -p hyperlight-wasm
cargo run -p hyperlight-wasm-aot compile --component greeter.wasm greeter.aot
```

Host (Rust) generates bindings directly from the WIT file, registers the host implementation, loads the component, and calls it:

```rust
mod bindings {
    hyperlight_component_macro::host_bindgen!(wit: "greeter.wit");
}

let mut proto = SandboxBuilder::new().build()?;
let rt = bindings::register_host_functions(&mut proto, state)?;

let sb = proto.load_runtime()?.load_module("greeter.aot")?;
let mut wrapped = bindings::GreeterWorldSandbox::new(sb, rt);
let greeter = bindings::example::greeter::GreeterWorldExports::greeter(&mut wrapped);

let greeting = greeter.greet("World".to_string())?;
println!("{greeting}"); // "Hello World!"
```

Guest state persists across calls. Use `snapshot()` and `restore()` on `LoadedWasmSandbox` to save and reset VM memory between calls.

See [docs/component-model.md](./docs/component-model.md) for full Component Model configuration (multi-world packages, macro debugging, and binary-encoded WIT), [RustDev.md](./RustDev.md) for core module usage and the sandbox lifecycle, and [src/hyperlight_wasm/examples](./src/hyperlight_wasm/examples) for runnable examples.

## Other Languages

Preview bindings are available for C and .NET. Both load a guest runtime built for the component's world from a file.

* [src/hyperlight_wasm_capi](./src/hyperlight_wasm_capi): C API with header `include/hyperlight_wasm.h`
* [dotnet](./dotnet): .NET packages (`Hyperlight.Wasm` and `Hyperlight.Wasm.Build`) with C# bindings generated from WIT

## Getting Started

Skip local setup with a GitHub Codespace:

[![Open in GitHub Codespaces](https://github.com/codespaces/badge.svg)](https://codespaces.new/hyperlight-dev/hyperlight-wasm)

### Prerequisites

All platforms require:

* [Rust](https://www.rust-lang.org/tools/install) 1.99.1 for the host, 1.94.1 for the LTS guest runtime, and nightly-2026-12-08 for the latest Wasmtime guest runtime. The build selects the guest toolchain with rustup.
* [just](https://github.com/casey/just) 1.5.0 or later (`cargo install just`). Avoid package managers that install older versions.
* [Git](https://git-scm.com/)

Install the pinned WebAssembly and Hyperlight CLI tools (`wasm-tools`, `cargo-component`, `wit-bindgen`, and `cargo-hyperlight`) with:

```console
just ensure-tools
```

Platform-specific setup:

* Linux (KVM): install `build-essential`, confirm KVM is available (`sudo apt install cpu-checker && kvm-ok`), and add your user to the `kvm` group (`sudo adduser $USER kvm`).
* Linux (MSHV): requires a kernel with `/dev/mshv` enabled.
* Windows (WHP): install [PowerShell](https://github.com/PowerShell/PowerShell) and enable Windows Hypervisor Platform:
  ```powershell
  Enable-WindowsOptionalFeature -Online -FeatureName HyperVisorPlatform
  ```
* macOS (HVF): install Xcode Command Line Tools (`xcode-select --install`) and LLVM (`brew install llvm`).

### Building and Testing

Build the Rust library:

```console
just build
```

Build the example WebAssembly modules and components used by tests and examples:

```console
just build-examples
```

`just build-wasm-examples` uses `wasi-sdk` from `WASI_SDK_PATH` or `/opt/wasi-sdk`, and downloads it into `target` if not found.

Run the test suite and try an example:

```console
just test
cargo run --example helloworld
```

## Platform Support

| Host OS | Architecture | Hypervisor |
| ------- | ------------ | ---------- |
| Linux   | x86-64       | [KVM], [MSHV] |
| Linux   | AArch64      | [KVM]      |
| Windows | x86-64       | [WHP]      |
| Windows | AArch64      | [WHP]      |
| macOS   | AArch64      | [HVF]      |

[KVM]: https://linux-kvm.org/page/Main_Page
[MSHV]: https://github.com/rust-vmm/mshv
[WHP]: https://docs.microsoft.com/en-us/virtualization/api/#windows-hypervisor-platform
[HVF]: https://developer.apple.com/documentation/hypervisor

## Repository Structure

| Directory | Description |
| --- | --- |
| [src/hyperlight_wasm](./src/hyperlight_wasm) | Host library for creating and managing Wasm micro VM sandboxes |
| [src/hyperlight_wasm_runtime](./src/hyperlight_wasm_runtime) | Guest binary embedding Wasmtime inside a Hyperlight micro VM |
| [src/hyperlight_wasm_aot](./src/hyperlight_wasm_aot) | CLI tool for precompiling Wasm modules and components to `.aot` files |
| [src/hyperlight_wasm_macro](./src/hyperlight_wasm_macro) | Procedural macros for generating WIT bindings in the guest runtime |
| [src/hyperlight_wasm_capi](./src/hyperlight_wasm_capi) | C API wrapper around `hyperlight-wasm` |
| [src/hyperlight_wasm_csharp_bindgen](./src/hyperlight_wasm_csharp_bindgen) | Native library that generates C# host bindings from WIT |
| [dotnet](./dotnet) | .NET runtime and build packages with C# bindings generated from WIT |
| [src/examples_common](./src/examples_common) | Shared helpers for host examples |
| [src/tests](./src/tests) | C and Rust guest Wasm modules and components for tests and examples |
| [docs](./docs) | Guides for [Component Model configuration](./docs/component-model.md), [observability](./docs/observability.md), and [debugging Wasm modules](./docs/wasm-modules-debugging.md) |

## Related Projects

* [hyperlight](https://github.com/hyperlight-dev/hyperlight): Lightweight VMM for running untrusted code in micro VMs
* [cargo-hyperlight](https://github.com/hyperlight-dev/cargo-hyperlight): Cargo subcommand for building and scaffolding Hyperlight guests
* [hyperlight-js](https://github.com/hyperlight-dev/hyperlight-js): Run JavaScript inside Hyperlight micro VMs
* [hyperlight-sandbox](https://github.com/hyperlight-dev/hyperlight-sandbox): Multi-backend sandboxing framework for running untrusted code with controlled host capabilities, with Python, .NET, and Rust SDKs
* [hyperlight-unikraft](https://github.com/hyperlight-dev/hyperlight-unikraft): Run Linux applications (Python, Node.js, Go, Rust, C/C++) on Hyperlight micro VMs using Unikraft as the guest kernel

## Contributing

See [CONTRIBUTING.md](./CONTRIBUTING.md).

## Community

* Meetings: Mondays at 09:00 PST/PDT ([convert to your time](https://dateful.com/convert/pst-pdt-pacific-time?t=09)). Agenda and join info in the [Community Meeting Notes](https://hackmd.io/blCrncfOSEuqSbRVT9KYkg#Agenda). See the calendar at https://zoom-lfx.platform.linuxfoundation.org/meetings/hyperlight?view=month
* Slack: [#hyperlight](https://cloud-native.slack.com/archives/hyperlight) on CNCF Slack ([join here](https://www.cncf.io/membership-faq/#how-do-i-join-cncfs-slack)).
* Docs: [RustDev.md](./RustDev.md) and [docs/](./docs)
* Code of Conduct: [Microsoft Open Source Code of Conduct](./CODE_OF_CONDUCT.md)

---

[![FOSSA License Status](https://app.fossa.com/api/projects/git%2Bgithub.com%2Fhyperlight-dev%2Fhyperlight-wasm.svg?type=shield&issueType=license)](https://app.fossa.com/projects/git%2Bgithub.com%2Fhyperlight-dev%2Fhyperlight-wasm?ref=badge_shield&issueType=license)
[![FOSSA Security Status](https://app.fossa.com/api/projects/git%2Bgithub.com%2Fhyperlight-dev%2Fhyperlight-wasm.svg?type=shield&issueType=security)](https://app.fossa.com/projects/git%2Bgithub.com%2Fhyperlight-dev%2Fhyperlight-wasm?ref=badge_shield&issueType=security)
