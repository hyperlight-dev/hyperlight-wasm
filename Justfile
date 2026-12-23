import 'c.just'

default-target:= "debug"
default-tag:= "latest"
mkdir-arg := if os() == "windows" { "-Force" } else { "-p" }
latest-release:= if os() == "windows" {"$(git tag -l --sort=v:refname | select -last 2 | select -first 1)"} else {`git tag -l --sort=v:refname | tail -n 2 | head -n 1`}
wit-world := if os() == "windows" { "$env:WIT_WORLD=\"" + justfile_directory() + "\\src\\tests\\rust_guests\\component_sample\\wit\\component-world.wasm" + "\";" } else { "WIT_WORLD=" + justfile_directory() + "/src/tests/rust_guests/component_sample/wit/component-world.wasm" }
wit-world-c := if os() == "windows" { "$env:WIT_WORLD=\"" + justfile_directory() + "\\src\\tests\\c_guests\\wasmsamples\\components\\runcomponent-world.wasm" + "\";" } else { "WIT_WORLD=" + justfile_directory() + "/src/tests/c_guests/wasmsamples/components/runcomponent-world.wasm" }
wit-world-name-greeter := if os() == "windows" { "$env:WIT_WORLD_NAME=\"greeter-world\";" } else { "WIT_WORLD_NAME=greeter-world" }
wit-world-wasi-http := if os() == "windows" { "$env:WIT_WORLD=\"" + justfile_directory() + "\\src\\tests\\rust_guests\\wasi_http_sample\\wit\\wasi-http.wit" + "\";" } else { "WIT_WORLD=" + justfile_directory() + "/src/tests/rust_guests/wasi_http_sample/wit/wasi-http.wit" }
wit-world-name-service := if os() == "windows" { "$env:WIT_WORLD_NAME=\"service\";" } else { "WIT_WORLD_NAME=service" }

set windows-shell := ["pwsh.exe", "-NoLogo", "-Command"]

make-vendor-tar:
    tar cf ./src/hyperlight_wasm/vendor.tar \
        --owner=0 --group=0 \
        --exclude-vcs-ignores \
        -C ./src wasm_runtime hyperlight_wasm_macro

wasm-tools-version := "1.235.0"
wit-bindgen-version := "0.58.0"
cargo-hyperlight-version := "0.1.16"

# Installs a crate unless `<command> --version` already reports the pinned version.
[private]
ensure-tool crate version command:
    {{ if os() == "windows" { "if (-not ($(try { " + command + " --version 2>$null } catch {}) -like '*" + version + "*')) { cargo install --locked --force --version " + version + " " + crate + " }" } else { command + " --version 2>/dev/null | grep -qF '" + version + "' || cargo install --locked --force --version " + version + " " + crate } }}

ensure-tools: (ensure-tool "wasm-tools" wasm-tools-version "wasm-tools") (ensure-tool "wit-bindgen-cli" wit-bindgen-version "wit-bindgen") ensure-cargo-hyperlight

ensure-cargo-hyperlight: (ensure-tool "cargo-hyperlight" cargo-hyperlight-version "cargo hyperlight")

# Install a guest compiler and components from its toolchain directory.
ensure-guest-toolchain directory=".":
    cd src/hyperlight_wasm_runtime/{{ directory }} && rustup toolchain install --no-self-update

# Install both guest compilers for checks that build LTS and latest.
ensure-guest-toolchains: ensure-guest-toolchain (ensure-guest-toolchain "latest")

build-all target=default-target features="": (build target features) (build-examples target features) 

build target=default-target features="":
    cargo build -p hyperlight-wasm {{ if features =="" {''} else if features=="no-default-features" {"--no-default-features" } else {"--no-default-features -F " + features } }} --verbose --profile={{ if target == "debug" {"dev"} else { target } }}

mkdir-redist target=default-target:
    mkdir {{ mkdir-arg }} build
    mkdir {{ mkdir-arg }} build/{{ target }}

compile-wit:
    wasm-tools component wit ./src/tests/c_guests/wasmsamples/components/runcomponent.wit -w -o ./src/tests/c_guests/wasmsamples/components/runcomponent-world.wasm
    wasm-tools component wit ./src/tests/rust_guests/component_sample/wit/example.wit -w -o ./src/tests/rust_guests/component_sample/wit/component-world.wasm

build-examples target=default-target features="": (build-wasm-examples target features) (build-rust-wasm-examples target features) (build-rust-component-examples target features)

build-rust-wasm-examples target=default-target features="": (mkdir-redist target)
    rustup target add wasm32-unknown-unknown
    cd ./src/tests/rust_guests/rust_wasm_samples && cargo build --target wasm32-unknown-unknown --profile={{ if target == "debug" {"dev"} else { target } }}
    cargo run -p hyperlight-wasm-aot compile {{ if features =~ "gdb" {"--debug"} else {""} }} {{ if features =~ "wasmtime_latest" {"--wasmtime-version latest"} else {""} }} ./src/tests/rust_guests/rust_wasm_samples/target/wasm32-unknown-unknown/{{ target }}/rust_wasm_samples.wasm ./build/{{ target }}/rust_wasm_samples.aot

build-pulley-rust-wasm-examples target=default-target features="": (mkdir-redist target)
    rustup target add wasm32-unknown-unknown
    cd ./src/tests/rust_guests/rust_wasm_samples && cargo build --target wasm32-unknown-unknown --profile={{ if target == "debug" {"dev"} else { target } }}
    cargo run -p hyperlight-wasm-aot compile --pulley {{ if features =~ "gdb" {"--debug"} else {""} }} {{ if features =~ "wasmtime_latest" {"--wasmtime-version latest"} else {""} }} ./src/tests/rust_guests/rust_wasm_samples/target/wasm32-unknown-unknown/{{ target }}/rust_wasm_samples.wasm ./build/{{ target }}/rust_wasm_samples.aot

build-rust-component-examples target=default-target features="": (compile-wit)
    rustup target add wasm32-unknown-unknown
    cd ./src/tests/rust_guests/component_sample && cargo build --profile={{ if target == "debug" {"dev"} else { target } }}
    cargo run -p hyperlight-wasm-aot compile {{ if features =~ "gdb" {"--debug"} else {""} }} {{ if features =~ "wasmtime_latest" {"--wasmtime-version latest"} else {""} }} {{ if features =~ "component_model_async" {"--component-model-async"} else {""} }} --component ./src/tests/rust_guests/component_sample/target/wasm32-unknown-unknown/{{ target }}/component_sample.wasm ./build/{{ target }}/component_sample.aot
    cd ./src/tests/rust_guests/greeter_sample && cargo build --profile={{ if target == "debug" {"dev"} else { target } }}
    cargo run -p hyperlight-wasm-aot compile {{ if features =~ "gdb" {"--debug"} else {""} }} {{ if features =~ "wasmtime_latest" {"--wasmtime-version latest"} else {""} }} {{ if features =~ "component_model_async" {"--component-model-async"} else {""} }} --component ./src/tests/rust_guests/greeter_sample/target/wasm32-unknown-unknown/{{ target }}/greeter_sample.wasm ./build/{{ target }}/greeter_sample.aot

build-pulley-rust-component-examples target=default-target features="": (compile-wit)
    rustup target add wasm32-unknown-unknown
    cd ./src/tests/rust_guests/component_sample && cargo build --profile={{ if target == "debug" {"dev"} else { target } }}
    cargo run -p hyperlight-wasm-aot compile --pulley {{ if features =~ "gdb" {"--debug"} else {""} }} {{ if features =~ "wasmtime_latest" {"--wasmtime-version latest"} else {""} }} {{ if features =~ "component_model_async" {"--component-model-async"} else {""} }} --component ./src/tests/rust_guests/component_sample/target/wasm32-unknown-unknown/{{ target }}/component_sample.wasm ./build/{{ target }}/component_sample.aot

# Builds the wasi:http sample, which uses component-model async and so needs the latest Wasmtime.
build-wasi-http-sample target=default-target features="": (mkdir-redist target)
    rustup target add wasm32-unknown-unknown
    cd ./src/tests/rust_guests/wasi_http_sample && cargo build --profile={{ if target == "debug" {"dev"} else { target } }}
    cargo run -p hyperlight-wasm-aot compile {{ if features =~ "gdb" {"--debug"} else {""} }} --wasmtime-version latest --component-model-async --component ./src/tests/rust_guests/wasi_http_sample/target/wasm32-unknown-unknown/{{ target }}/wasi_http_sample.wasm ./build/{{ target }}/wasi_http_sample.aot

check target=default-target: ensure-cargo-hyperlight ensure-guest-toolchain
    cargo check --profile={{ if target == "debug" {"dev"} else { target } }}
    cd src/tests/rust_guests/rust_wasm_samples  && cargo check --profile={{ if target == "debug" {"dev"} else { target } }}
    cd src/tests/rust_guests/component_sample  && cargo check --profile={{ if target == "debug" {"dev"} else { target } }}
    cd src/tests/rust_guests/greeter_sample  && cargo check --profile={{ if target == "debug" {"dev"} else { target } }}
    cd src/tests/rust_guests/wasi_http_sample  && cargo check --profile={{ if target == "debug" {"dev"} else { target } }}
    cd src/hyperlight_wasm_runtime && cargo hyperlight check --profile={{ if target == "debug" {"dev"} else { target } }}
    cd src/hyperlight_wasm_macro && cargo check --profile={{ if target == "debug" {"dev"} else { target } }}

fmt-check:
    rustup toolchain install nightly -c rustfmt && cargo +nightly fmt -v --all -- --check
    cd src/tests/rust_guests/rust_wasm_samples && rustup toolchain install nightly -c rustfmt && cargo +nightly fmt -v --all -- --check
    cd src/tests/rust_guests/component_sample && rustup toolchain install nightly -c rustfmt && cargo +nightly fmt -v --all -- --check
    cd src/tests/rust_guests/greeter_sample && rustup toolchain install nightly -c rustfmt && cargo +nightly fmt -v --all -- --check
    cd src/tests/rust_guests/wasi_http_sample && rustup toolchain install nightly -c rustfmt && cargo +nightly fmt -v --all -- --check
    cd src/hyperlight_wasm_runtime && rustup toolchain install nightly -c rustfmt && cargo +nightly fmt -v --all -- --check
    cd src/hyperlight_wasm_macro && rustup toolchain install nightly -c rustfmt && cargo +nightly fmt -v --all -- --check

fmt:
    rustup toolchain install nightly -c rustfmt
    cargo +nightly fmt --all
    cd src/tests/rust_guests/rust_wasm_samples &&  cargo +nightly fmt -v --all
    cd src/tests/rust_guests/component_sample &&  cargo +nightly fmt -v --all
    cd src/tests/rust_guests/greeter_sample &&  cargo +nightly fmt -v --all
    cd src/tests/rust_guests/wasi_http_sample &&  cargo +nightly fmt -v --all
    cd src/hyperlight_wasm_runtime && cargo +nightly fmt -v --all
    cd src/hyperlight_wasm_macro && cargo +nightly fmt -v --all

# On Windows runners, GH actions extractions/setup-just installs an
# amd64 version of just, instead of a native aarch64 version. This
# seems to be mostly okay, but it means that arch() in the justfile
# will return x86_64 rather than aarch64. So, in aarch64 CI (where
# this problem happens) we use an env var to override the arch.
arch := env("JUST_OVERRIDE_ARCH", arch())

clippy-excluded-features := if arch == "x86_64" { "" } else { "gdb,trace_guest,crashdump" }
clippy-runtime-features := if arch == "x86_64" { ",gdb,trace_guest" } else { "" }

clippy target=default-target: ensure-cargo-hyperlight ensure-guest-toolchains
    cargo clippy --workspace --exclude hyperlight-wasm-runtime --exclude hyperlight-wasm-macro --profile={{ if target == "debug" {"dev"} else { target } }} --all-targets --features "$(cargo metadata --format-version 1 --no-deps | jq -r '[.packages[]|.name as$pkg|.features|keys[]|select(.!="default" and (IN($ARGS.positional[0]//" "|split(",")[])|not))|$pkg+"/"+.]|join(",")' --args {{clippy-excluded-features}})" -- -D warnings
    cd src/tests/rust_guests/rust_wasm_samples &&  cargo clippy --profile={{ if target == "debug" {"dev"} else { target } }} --all-targets --all-features -- -D warnings
    cd src/tests/rust_guests/component_sample &&  cargo clippy --profile={{ if target == "debug" {"dev"} else { target } }} --all-targets --all-features -- -D warnings
    cd src/tests/rust_guests/greeter_sample &&  cargo clippy --profile={{ if target == "debug" {"dev"} else { target } }} --all-targets --all-features -- -D warnings
    cd src/tests/rust_guests/wasi_http_sample &&  cargo clippy --profile={{ if target == "debug" {"dev"} else { target } }} --all-targets --all-features -- -D warnings
    # hyperlight_wasm_runtime has mutually exclusive wasmtime features, so we run clippy for each separately with all other features
    cd src/hyperlight_wasm_runtime/latest && cargo hyperlight clippy --manifest-path ../Cargo.toml --profile={{ if target == "debug" {"dev"} else { target } }} --all-targets --no-default-features --features wasmtime_latest{{clippy-runtime-features}},pulley,component_model_async -- -D warnings
    cd src/hyperlight_wasm_runtime && cargo hyperlight clippy --profile={{ if target == "debug" {"dev"} else { target } }} --all-targets --no-default-features --features wasmtime_lts{{clippy-runtime-features}} -- -D warnings
    cd src/hyperlight_wasm_macro && cargo clippy --profile={{ if target == "debug" {"dev"} else { target } }} --all-targets --all-features -- -D warnings

# TESTING
# Metrics tests cannot run with other tests they are marked as ignored so that cargo test works
# There may be tests that we really want to ignore so we cant just use --ignored and run then we have to
# specify the test name of the ignored tests that we want to run
# Additionally, we have to run the tests with the function_call_metrics feature enabled separately
# AOT tests cover both Wasmtime versions independently of the host's runtime features.
test target=default-target features="": (test-aot target)
    cargo test --workspace --exclude hyperlight-wasm-aot {{ if features =="" {''} else if features=="no-default-features" {"--no-default-features" } else {"--no-default-features -F " + features } }}  --profile={{ if target == "debug" {"dev"} else { target } }}
    cargo test --workspace --exclude hyperlight-wasm-aot test_metrics {{ if features =="" {''} else if features=="no-default-features" {"--no-default-features -F function_call_metrics" } else {"--no-default-features -F function_call_metrics," + features } }}  --profile={{ if target == "debug" {"dev"} else { target } }} -- --ignored 

# Runs the standalone AOT CLI regression tests without a hypervisor.
test-aot target=default-target:
    cargo test --locked -p hyperlight-wasm-aot --profile={{ if target == "debug" {"dev"} else { target } }}

# Runs the wasi:http smoke test. It enables component_model_async, which needs the latest Wasmtime.
test-wasi-http target=default-target features="": (build-wasi-http-sample target features) (test-wasi-http-prebuilt target features)

# Runs the wasi:http smoke test on the wasi_http_sample that build-wasi-http-sample builds.
test-wasi-http-prebuilt target=default-target features="":
    {{ wit-world-wasi-http }} {{ wit-world-name-service }} cargo test -p hyperlight-wasm {{ if features =="" {''} else {"--no-default-features -F kvm -F " + features } }} -F component_model_async --profile={{ if target == "debug" {"dev"} else { target } }} --test wasi_http_test -- --include-ignored

set-env-command := if os() == "windows" { "$env:" } else { "export " }
# Cargo launches test and example binaries through the runner in this variable.
no-run-runner-var := "CARGO_TARGET_" + uppercase(arch) + (if os() == "windows" { "_PC_WINDOWS_MSVC" } else if os() == "macos" { "_APPLE_DARWIN" } else { "_UNKNOWN_LINUX_GNU" }) + "_RUNNER"
# Cargo runs `<runner> <binary> <args>`. Both forms exit 0 and ignore the rest.
no-run-runner := if os() == "windows" { "cmd /c rem" } else { "true" }

# Builds what a CI build job compiles, to fill the CI cache. Tests and examples build but do not run.
prime-caches target=default-target features="":
    just build {{ target }} {{ features }}
    {{ set-env-command }}{{ no-run-runner-var }}='{{ no-run-runner }}'; just test {{ target }} {{ features }} && just examples-ci-prebuilt {{ target }} {{ features }}

examples-modules target=default-target features="": (build-wasm-examples target features) (build-rust-wasm-examples target features) (run-examples-modules target features)

run-examples-modules target=default-target features="":
    cargo run {{ if features =="" {''} else {"--no-default-features -F " + features } }} --profile={{ if target == "debug" {"dev"} else { target } }} --example helloworld
    cargo run {{ if features =="" {''} else {"--no-default-features -F " + features } }} --profile={{ if target == "debug" {"dev"} else { target } }} --example hostfuncs
    cargo run {{ if features =="" {''} else {"--no-default-features -F " + features } }} --profile={{ if target == "debug" {"dev"} else { target } }} --example rust_wasm_examples
    cargo run {{ if features =="" {''} else {"--no-default-features -F " + features } }} --profile={{ if target == "debug" {"dev"} else { target } }} --example interruption
    cargo run {{ if features =="" {''} else {"--no-default-features -F function_call_metrics," + features } }} --profile={{ if target == "debug" {"dev"} else { target } }} --example metrics
    cargo run {{ if features =="" {"--no-default-features --features kvm,mshv3"} else {"--no-default-features -F function_call_metrics," + features } }} --profile={{ if target == "debug" {"dev"} else { target } }} --example metrics

examples-ci target=default-target features="": (examples-modules target features) (examples-components target features) (examples-pulley target features)

# Runs the examples-ci examples on the modules build-ci-examples builds.
examples-ci-prebuilt target=default-target features="": (run-examples-modules target features) (run-examples-components target features) (use-pulley-examples target) (run-examples-pulley target features)
    {{ if features =~ "wasmtime_latest" { "just test-wasi-http-prebuilt " + target + " " + features } else { "" } }}

# Builds every module the CI build jobs load for the given profiles. C modules build in release
# only. Pulley builds go to build/<profile>/pulley. The wasi:http sample builds only with
# wasmtime_latest.
build-ci-examples features="" profiles="debug release": (build-wasm-examples "release" features)
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ " {{ profiles }} " == *" debug "* ]]; then
        mkdir -p build/debug
        cp build/release/*.aot build/debug/
    fi
    for target in {{ profiles }}; do
        just build-pulley-rust-wasm-examples $target {{ features }}
        just build-pulley-rust-component-examples $target {{ features }}
        mkdir -p build/$target/pulley
        mv build/$target/rust_wasm_samples.aot build/$target/component_sample.aot build/$target/pulley/
        just build-rust-wasm-examples $target {{ features }}
        just build-rust-component-examples $target {{ features }}
        if [[ "{{ features }}" == *wasmtime_latest* ]]; then
            just build-wasi-http-sample $target {{ features }}
        fi
    done

[private]
use-pulley-examples target=default-target:
    {{ if os() == "windows" { "Copy-Item -Force" } else { "cp" } }} build/{{ target }}/pulley/*.aot build/{{ target }}/

# Builds and runs the component examples. With wasmtime_latest, it also runs the wasi:http smoke test.
examples-components target=default-target features="": (build-rust-component-examples target features) (run-examples-components target features)
    {{ if features =~ "wasmtime_latest" { "just test-wasi-http " + target + " " + features } else { "" } }}

run-examples-components target=default-target features="":
    {{ wit-world }} cargo run {{ if features =="" {''} else {"--no-default-features -F kvm -F " + features } }} --profile={{ if target == "debug" {"dev"} else { target } }} --example component_example
    {{ wit-world }} cargo test -p hyperlight-wasm {{ if features =="" {''} else {"--no-default-features -F kvm -F " + features } }} -F experimental_runtime_file --profile={{ if target == "debug" {"dev"} else { target } }} --lib -- snapshot::tests::component loaded_wasm_sandbox::tests::component
    {{ wit-world-c }} cargo run {{ if features =="" {''} else {"--no-default-features -F kvm -F " + features } }} --profile={{ if target == "debug" {"dev"} else { target } }} --example c-component
    {{ wit-world }} {{ wit-world-name-greeter }} cargo run {{ if features =="" {''} else {"--no-default-features -F kvm -F " + features } }} --profile={{ if target == "debug" {"dev"} else { target } }} --example component_greeter_example
    {{ wit-world }} cargo test -p hyperlight-wasm-capi {{ if features =="" {''} else {"--no-default-features -F kvm -F " + features } }} --profile={{ if target == "debug" {"dev"} else { target } }} -- --include-ignored

# Builds the native libraries for the .NET tests
dotnet-test-assets target=default-target features="":
    cargo build -p hyperlight-wasm-capi -p hyperlight-wasm-csharp-bindgen {{ if features =="" {''} else {"--no-default-features -F kvm -F " + features } }} --profile={{ if target == "debug" {"dev"} else { target } }}

# Runs the .NET tests. Needs the .NET 8 SDK or later.
dotnet-test target=default-target features="": (build-rust-component-examples target features) (dotnet-test-prebuilt target features)

# Runs the .NET tests on the component_sample component that build-ci-examples builds. The test
# build creates the runtime and compiles the component with hyperlight-wasm-aot. Release runs
# build the runtime in the hyperlight-wasm build script's directory to reuse its Wasmtime
# build. Debug runs use the default directory under obj.
dotnet-test-prebuilt target=default-target features="": (dotnet-test-assets target features)
    cargo build -p hyperlight-wasm-aot
    just dotnet-run-tests {{ target }} -p:HyperlightWasmAot={{ justfile_directory() }}/target/debug/hyperlight-wasm-aot{{ if os() == "windows" {".exe"} else {""} }} {{ if target == "debug" {""} else {"-p:HyperlightRuntimeTargetDirectory=" + justfile_directory() + "/target/hyperlight-wasm-runtime/"} }} {{ if features =~ "wasmtime_latest" {"-p:HyperlightWasmtimeVersion=latest"} else {""} }}

dotnet-tests := "dotnet/tests/Hyperlight.Wasm.Tests"

# A hung test fails after 5 minutes and is named in the output.
[private]
[linux]
dotnet-run-tests target *args:
    dotnet test {{ dotnet-tests }} -c {{ if target == "debug" {"Debug"} else {"Release"} }} --blame-hang-timeout 5m --blame-hang-dump-type none {{ args }}

[private]
[windows]
dotnet-run-tests target *args:
    dotnet test {{ dotnet-tests }} -c {{ if target == "debug" {"Debug"} else {"Release"} }} --blame-hang-timeout 5m --blame-hang-dump-type none {{ args }}
    if ('{{ arch }}' -eq 'x86_64') { dotnet run --project dotnet/tests/Hyperlight.Wasm.FrameworkSmoke --framework net472 -c {{ if target == "debug" {"Debug"} else {"Release"} }} }

# `dotnet test` runs tests inside the dotnet host, which lacks the hypervisor entitlement.
# The test project is an executable, so sign it with the entitlement and run it.
[private]
[macos]
dotnet-run-tests target *args:
    dotnet build {{ dotnet-tests }} -c {{ if target == "debug" {"Debug"} else {"Release"} }} {{ args }}
    codesign -f -s - --entitlements dev/macos-entitlements.plist {{ dotnet-tests }}/bin/{{ if target == "debug" {"Debug"} else {"Release"} }}/net8.0/Hyperlight.Wasm.Tests
    {{ dotnet-tests }}/bin/{{ if target == "debug" {"Debug"} else {"Release"} }}/net8.0/Hyperlight.Wasm.Tests

# Packs the .NET packages for this machine's runtime identifier into dotnet/artifacts
dotnet-pack target="release":
    cargo build -p hyperlight-wasm-capi -p hyperlight-wasm-csharp-bindgen --profile={{ if target == "debug" {"dev"} else { target } }}
    dotnet pack dotnet/src/Hyperlight.Wasm -c {{ if target == "debug" {"Debug"} else {"Release"} }} -o dotnet/artifacts
    dotnet pack dotnet/src/Hyperlight.Wasm.Build -c {{ if target == "debug" {"Debug"} else {"Release"} }} -o dotnet/artifacts

dotnet-rid := (if os() == "windows" { "win" } else if os() == "macos" { "osx" } else { "linux" }) + (if arch == "x86_64" { "-x64" } else { "-arm64" })
native-lib-prefix := if os() == "windows" { "" } else { "lib" }
native-lib-suffix := if os() == "windows" { ".dll" } else if os() == "macos" { ".dylib" } else { ".so" }

# Builds the .NET packages' native libraries in release and copies them to dotnet/native/runtimes/<rid>/native
dotnet-native:
    cargo build -p hyperlight-wasm-capi -p hyperlight-wasm-csharp-bindgen --release
    mkdir {{ mkdir-arg }} dotnet/native/runtimes/{{ dotnet-rid }}/native
    {{ if os() == "windows" { "Copy-Item -Force" } else { "cp" } }} target/release/{{ native-lib-prefix }}hyperlight_wasm_capi{{ native-lib-suffix }} dotnet/native/runtimes/{{ dotnet-rid }}/native/
    {{ if os() == "windows" { "Copy-Item -Force" } else { "cp" } }} target/release/{{ native-lib-prefix }}hyperlight_wasm_csharp_bindgen{{ native-lib-suffix }} dotnet/native/runtimes/{{ dotnet-rid }}/native/

# Packs version `version` of the .NET packages with the linux-x64, win-x64 and osx-arm64 libraries staged in dotnet/native/runtimes into dotnet/artifacts
dotnet-pack-prebuilt version: (dotnet-pack-project "Hyperlight.Wasm" version) (dotnet-pack-project "Hyperlight.Wasm.Build" version)

[private]
dotnet-pack-project project version:
    dotnet pack dotnet/src/{{ project }} -c Release -o dotnet/artifacts -p:HyperlightNativeRuntimesDir={{ justfile_directory() }}/dotnet/native/runtimes/ -p:Version={{ version }}

# Test a component and a module compiled with pulley
examples-pulley target=default-target features="": (build-pulley-rust-component-examples target features) (build-pulley-rust-wasm-examples target features) (run-examples-pulley target features)

run-examples-pulley target=default-target features="":
    {{ wit-world }} cargo run {{ if features =="" {'-F pulley'} else {"--no-default-features -F kvm,pulley -F " + features } }} --profile={{ if target == "debug" {"dev"} else { target } }} --example component_example
    cargo run {{ if features =="" {'-F pulley'} else {"--no-default-features -F pulley -F " + features } }} --profile={{ if target == "debug" {"dev"} else { target } }} --example rust_wasm_examples

# warning, compares to and then OVERWRITES the given baseline
bench-ci baseline target="release" features="":
    cd src/hyperlight_wasm && cargo bench --profile={{ if target == "debug" {"dev"} else { target } }} {{ if features =="" {''} else { "--features " + features } }} --bench benchmarks -- --verbose --save-baseline {{baseline}}
    cd src/hyperlight_wasm; {{wit-world-c}} cargo bench --profile={{ if target == "debug" {"dev"} else { target } }} {{ if features =="" {''} else { "--features " + features } }} --bench benchmarks_components -- --verbose --save-baseline {{baseline}}-components
bench target="release" features="": (bench-wasm target features) (bench-components target features)
bench-wasm target="release" features="":
    cd src/hyperlight_wasm &&  cargo bench --profile={{ if target == "debug" {"dev"} else { target } }} {{ if features =="" {''} else { "--features " + features } }} --bench benchmarks -- --verbose 
bench-components target="release" features="":
    cd src/hyperlight_wasm; {{wit-world-c}} cargo bench --profile={{ if target == "debug" {"dev"} else { target } }} {{ if features =="" {''} else { "--features " + features } }} --bench benchmarks_components -- --verbose
bench-download os hypervisor cpu tag="":
    gh release download {{ tag }} -D ./src/hyperlight_wasm/target/ -p benchmarks_{{ os }}_{{ hypervisor }}_{{ cpu }}.tar.gz
    mkdir {{ mkdir-arg }} ./src/hyperlight_wasm/target/criterion
    tar -zxvf ./src/hyperlight_wasm/target/benchmarks_{{ os }}_{{ hypervisor }}_{{ cpu }}.tar.gz -C ./src/hyperlight_wasm/target/criterion/ --strip-components=1
