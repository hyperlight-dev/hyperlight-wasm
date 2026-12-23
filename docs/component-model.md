# Component Model Configuration

Hyperlight Wasm supports synchronous WebAssembly Component Model (Preview 2) components, and has experimental support for [component-model async](#component-model-async-experimental). There is no built-in WASI implementation. The guest links only the imports declared in the WIT world, and the host provides their implementations.

## Building with a WIT file or directory

Set `WIT_WORLD` to a `.wit` file or a directory of `.wit` files when building `hyperlight-wasm`. The build produces a guest runtime specialized for that world:

```console
WIT_WORLD=/path/to/world.wit cargo build -p hyperlight-wasm
```

Precompile your guest component with `hyperlight-wasm-aot`:

```console
cargo run -p hyperlight-wasm-aot compile --component component.wasm component.aot
```

In your host application, generate typed host bindings from the same WIT file or directory:

```rust
mod bindings {
    hyperlight_component_macro::host_bindgen!(wit: "path/to/world.wit");
}
```

See [src/hyperlight_wasm/examples/component_greeter_example/main.rs](../src/hyperlight_wasm/examples/component_greeter_example/main.rs) and the [sockets sample](https://aka.ms/hyperlight-wasm-sockets-sample) for complete examples.

## Selecting a specific world

When a WIT package defines multiple worlds, set `WIT_WORLD_NAME` to choose which world to build into the guest runtime. If unset, the last world in the file is used.

```wit
package example:worlds;

world http-world {
    export http-interface;
}

world queue-world {
    export queue-interface;
}
```

```console
WIT_WORLD=/path/to/worlds.wit WIT_WORLD_NAME=http-world cargo build -p hyperlight-wasm
```

Pass the matching world name to `host_bindgen!`:

```rust
mod bindings {
    hyperlight_component_macro::host_bindgen!({
        wit: "path/to/worlds.wit",
        world: "http-world",
    });
}
```

## Component-model async (experimental)

The `component_model_async` feature turns on Wasmtime's component-model async support, so the WIT world can use `stream<u8>`, `future<T>`, and `async` functions. The feature enables `wasmtime_latest`. Build the runtime with it, and precompile components with `--component-model-async`:

```console
WIT_WORLD=/path/to/world.wit cargo build -p hyperlight-wasm -F component_model_async
cargo run -p hyperlight-wasm-aot compile --wasmtime-version latest --component-model-async --component component.wasm component.aot
```

Wasmtime records the flag in precompiled components, so a runtime built with the feature loads only components precompiled with the flag, and a runtime built without it loads only components precompiled without it. Modules need no flag.

Call async exports, and read the streams and futures that come from the component, inside the `block_on` or `run_until` method of the generated bindings. The generated host traits declare async imports as `async fn`s that get a `SyncHandle` of the host state. Async calls can overlap: one `block_on` can await several exports, and the component runs on while the host works on its imports. Only async exports can wait on async imports: the component model doesn't let a sync export or a start function block before it returns, so Wasmtime traps it.

Limitations:

* Streams carry only bytes (`stream<u8>`). Future payloads and the results of async functions can't contain streams or futures.
* The .NET bindings reject worlds with streams, futures, or async functions.
* A trap leaves the component unusable until you restore a snapshot or reload the module. It fails the pending calls of async exports, but streams and futures from the component may never finish.

[src/hyperlight_wasm/tests/wasi_http_test.rs](../src/hyperlight_wasm/tests/wasi_http_test.rs) sends wasi:http requests to the [wasi_http_sample](../src/tests/rust_guests/wasi_http_sample) component. Run it with `just test-wasi-http`.

## Debugging the component macro

Set `HYPERLIGHT_COMPONENT_MACRO_DEBUG` to write the expanded macro output to a file:

```console
cargo clean -p hyperlight-wasm
WIT_WORLD=/path/to/world.wit HYPERLIGHT_COMPONENT_MACRO_DEBUG=/tmp/guest.rs cargo build -p hyperlight-wasm
HYPERLIGHT_COMPONENT_MACRO_DEBUG=/tmp/host.rs cargo build
```

## Advanced: binary-encoded component types

If you already encode your WIT package as a WebAssembly component type (for example in a shared build pipeline), you can pass the `.wasm` file directly:

```console
wasm-tools component wit -w -o world.wasm world.wit
WIT_WORLD=/path/to/world.wasm cargo build -p hyperlight-wasm
```

In the host application, `hyperlight_component_macro::host_bindgen!()` with no arguments reads `WIT_WORLD` as a binary-encoded component type, or you can pass `wasm: "path/to/world.wasm"` explicitly.
