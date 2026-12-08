# Component Model Configuration

Hyperlight Wasm supports synchronous WebAssembly Component Model (Preview 2) components. There is no built-in WASI implementation. The guest links only the imports declared in the WIT world, and the host provides their implementations.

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
