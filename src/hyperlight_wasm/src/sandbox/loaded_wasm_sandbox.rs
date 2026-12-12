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

use std::fmt::Debug;
use std::sync::Arc;

use hyperlight_host::func::ValueTuple;
use hyperlight_host::hypervisor::InterruptHandle;
use hyperlight_host::sandbox::{Callable, SandboxStatus};
use hyperlight_host::{Result, Sandbox, log_then_return, new_error};

use super::metrics::METRIC_TOTAL_LOADED_WASM_SANDBOXES;
use super::snapshot::Snapshot;
use super::wasm_sandbox::WasmSandbox;
use crate::sandbox::metrics::{
    METRIC_ACTIVE_LOADED_WASM_SANDBOXES, METRIC_SANDBOX_LOADS, METRIC_SANDBOX_UNLOADS,
};

#[cfg(feature = "component_model_async")]
mod block_on;

/// A sandbox that has both a Wasm engine and an arbitrary Wasm module
/// loaded into memory.
///
/// `LoadedWasmSandbox`es are ready to execute
/// guest code and can execute a guest call, with `call_guest_function`,
/// multiple times. Each call to `call_guest_function` executes in the same
/// memory context. If you want to "reset" the memory context, create
/// a new `LoadedWasmSandbox` -- either from another `WasmSandbox` or by
/// calling `my_loaded_wasm_sandbox.devolve()?.evolve()?`
pub struct LoadedWasmSandbox {
    // inner is an Option<Inner> as we need to take ownership of it
    // We implement drop on the LoadedWasmSandbox to decrement the count of Sandboxes when it is dropped
    // because of this we cannot implement drop without making inner an Option (alternatively we could make Sandbox Copy but that would introduce other issues)
    inner: Option<Inner>,
    // The state the sandbox was in before loading a wasm module. Used for transitioning back to a `WasmSandbox` (unloading the wasm module).
    runtime_snapshot: Option<Snapshot<WasmSandbox>>,
}

/// The inner sandbox of a [`LoadedWasmSandbox`].
// `Lent` only exists while a drive holds the sandbox, so boxing `Owned` would
// add an allocation to every loaded sandbox for no gain.
#[allow(clippy::large_enum_variant)]
enum Inner {
    /// The loaded sandbox owns the inner sandbox.
    Owned(Sandbox),
    /// [`BlockOn::run_until`](hyperlight_host::sandbox::BlockOn::run_until)
    /// drives the inner sandbox and lends it back through this handle, so
    /// guest calls from the drive's work still reach it.
    #[cfg(feature = "component_model_async")]
    Lent(hyperlight_common::access::SyncHandle<Sandbox>),
}

impl LoadedWasmSandbox {
    /// Call the function in the guest with the name `fn_name`, passing
    /// parameters `params`.
    ///
    /// On success, return an `Ok` with the return
    /// value and a new copy of `Self` suitable for further use. On failure,
    /// return an appropriate `Err`.
    ///
    /// # Errors
    ///
    /// Returns `Err(HyperlightError::PoisonedSandbox)` if the sandbox is in a
    /// poisoned state. Use [`restore()`](Self::restore) to recover a poisoned
    /// sandbox before calling this method again.
    ///
    /// Note: A sandbox becomes poisoned when a *previous* call fails due to
    /// abnormal guest execution. That call returns the original error (e.g.,
    /// `ExecutionCanceledByHost` from `interrupt_handle().kill()`, or errors
    /// from guest panics, memory violations, etc.), and the sandbox is marked
    /// as poisoned. This method then returns `PoisonedSandbox` on subsequent
    /// calls until the sandbox is recovered.
    pub fn call_guest_function<Output: ValueTuple>(
        &mut self,
        fn_name: &str,
        params: impl ValueTuple,
    ) -> Result<Output> {
        match &mut self.inner {
            Some(Inner::Owned(inner)) => inner.call(fn_name, params),
            #[cfg(feature = "component_model_async")]
            Some(Inner::Lent(lent)) => lent.get(|inner| inner.call(fn_name, params)),
            None => log_then_return!("No inner Sandbox to call"),
        }
    }

    /// Take a snapshot of the current state of the sandbox.
    ///
    /// The snapshot can later be used with [`restore()`](Self::restore) to
    /// return the sandbox to this state.
    ///
    /// # Errors
    ///
    /// Returns `Err(HyperlightError::PoisonedSandbox)` if the sandbox is in a
    /// poisoned state. Use [`restore()`](Self::restore) with a previously
    /// taken snapshot to recover before taking a new snapshot.
    pub fn snapshot(&mut self) -> Result<Snapshot<LoadedWasmSandbox>> {
        let runtime = self
            .runtime_snapshot
            .as_ref()
            .ok_or_else(|| new_error!("No runtime snapshot"))?;
        match &mut self.inner {
            Some(Inner::Owned(inner)) => Ok(Snapshot::loaded(inner.snapshot()?, runtime)),
            _ => log_then_return!("No inner Sandbox to snapshot"),
        }
    }

    /// Restore the state of the sandbox to the state captured in the given snapshot.
    ///
    /// A later [`unload_module()`](Self::unload_module) returns to the runtime
    /// state from before the given snapshot's module was loaded.
    ///
    /// This method clears the poisoned state if the sandbox was poisoned, making
    /// it usable again for guest function calls.
    ///
    /// # Recovery from poisoned state
    ///
    /// If a sandbox becomes poisoned (e.g., after `interrupt_handle().kill()`),
    /// calling `restore()` with a valid snapshot will:
    /// 1. Clear the poisoned state
    /// 2. Reset memory to the snapshot state
    /// 3. Allow subsequent [`call_guest_function()`](Self::call_guest_function) calls to succeed
    pub fn restore(&mut self, snapshot: Snapshot<LoadedWasmSandbox>) -> Result<()> {
        let runtime = snapshot.runtime_snapshot();
        match &mut self.inner {
            Some(Inner::Owned(inner)) => {
                inner.restore(snapshot.inner())?;
                self.runtime_snapshot = Some(runtime);
                Ok(())
            }
            _ => log_then_return!("No inner Sandbox to restore"),
        }
    }

    /// Unload the wasm module and return a `WasmSandbox` that can be
    /// used to load another module.
    ///
    /// This method defers calling [`restore()`](Self::restore) to
    /// reset the sandbox to its pre-module state until a new module
    /// is loaded. However, the sandbox will always be restored when a
    /// new module is loaded, so a poisoned sandbox can be recovered
    /// by unloading and reloading a module.
    pub fn unload_module(mut self) -> Result<WasmSandbox> {
        let Some(Inner::Owned(sandbox)) = self.inner.take() else {
            return Err(new_error!("No inner Sandbox to unload"));
        };

        let snapshot = self
            .runtime_snapshot
            .take()
            .ok_or_else(|| new_error!("No snapshot of the WasmSandbox to unload"))?;

        metrics::counter!(METRIC_SANDBOX_UNLOADS).increment(1);
        Ok(WasmSandbox::dirty(sandbox, snapshot))
    }

    pub(super) fn new(
        inner: Sandbox,
        runtime_snapshot: Snapshot<WasmSandbox>,
    ) -> Result<LoadedWasmSandbox> {
        metrics::counter!(METRIC_SANDBOX_LOADS).increment(1);
        metrics::gauge!(METRIC_ACTIVE_LOADED_WASM_SANDBOXES).increment(1);
        metrics::counter!(METRIC_TOTAL_LOADED_WASM_SANDBOXES).increment(1);
        Ok(LoadedWasmSandbox {
            inner: Some(Inner::Owned(inner)),
            runtime_snapshot: Some(runtime_snapshot),
        })
    }

    /// Get a handle to the interrupt handler for this sandbox,
    /// capable of interrupting guest execution.
    pub fn interrupt_handle(&self) -> Result<Arc<dyn InterruptHandle>> {
        if let Some(Inner::Owned(inner)) = &self.inner {
            Ok(inner.interrupt_handle())
        } else {
            Err(new_error!(
                "WasmSandbox is None, cannot get interrupt handle"
            ))
        }
    }

    /// Get the current lifecycle state of the sandbox.
    ///
    /// # Errors
    ///
    /// Returns an error if the sandbox is in an invalid state.
    pub fn status(&self) -> Result<SandboxStatus> {
        match &self.inner {
            Some(Inner::Owned(inner)) => Ok(inner.status()),
            _ => log_then_return!("No inner Sandbox to check status"),
        }
    }

    /// Check if the sandbox is in a poisoned state.
    ///
    /// A sandbox becomes poisoned when guest execution does not complete normally,
    /// such as after:
    /// - Forced termination via `interrupt_handle().kill()`
    /// - Guest panic or abort
    /// - Memory violation
    /// - Stack or heap exhaustion
    ///
    /// Note: The call that causes poisoning returns the original error (e.g.,
    /// `ExecutionCanceledByHost`), not `PoisonedSandbox`. The sandbox is marked
    /// as poisoned after that error, and subsequent calls to
    /// [`call_guest_function()`](Self::call_guest_function) will return
    /// `Err(HyperlightError::PoisonedSandbox)`.
    ///
    /// A poisoned sandbox cannot execute guest functions until recovered via
    /// [`restore()`](Self::restore). Calling [`unload_module()`](Self::unload_module)
    /// will also recover a poisoned sandbox since it performs a restore internally.
    ///
    /// # Returns
    /// - `Ok(true)` if the sandbox is poisoned and needs recovery
    /// - `Ok(false)` if the sandbox is healthy and can execute guest functions
    /// - `Err` if the sandbox is in an invalid state
    #[deprecated(since = "0.15.0", note = "use status().is_poisoned() instead")]
    pub fn is_poisoned(&self) -> Result<bool> {
        Ok(self.status()?.is_poisoned())
    }
}

impl Callable for LoadedWasmSandbox {
    fn call<Output: ValueTuple>(
        &mut self,
        func_name: &str,
        args: impl ValueTuple,
    ) -> Result<Output> {
        self.call_guest_function(func_name, args)
    }
}

impl Drop for LoadedWasmSandbox {
    fn drop(&mut self) {
        metrics::gauge!(METRIC_ACTIVE_LOADED_WASM_SANDBOXES).decrement(1);
    }
}

impl Debug for LoadedWasmSandbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedWasmSandbox")
            .field("inner", &self.inner)
            .finish()
    }
}

impl Debug for Inner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Inner::Owned(sandbox) => f.debug_tuple("Owned").field(sandbox).finish(),
            #[cfg(feature = "component_model_async")]
            Inner::Lent(_) => f.debug_tuple("Lent").finish_non_exhaustive(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;

    use bytes::Bytes;
    use crossbeam_queue::ArrayQueue;
    use examples_common::get_wasm_module_path;
    use hyperlight_host::{HyperlightError, new_error};

    use super::{LoadedWasmSandbox, WasmSandbox};
    use crate::Result;
    use crate::sandbox::proto_wasm_sandbox::ProtoWasmSandbox;
    use crate::sandbox::sandbox_builder::SandboxBuilder;

    fn get_time_since_boot_microsecond() -> Result<i64> {
        let res = std::time::SystemTime::now()
            .duration_since(std::time::SystemTime::UNIX_EPOCH)?
            .as_micros();
        i64::try_from(res).map_err(HyperlightError::IntConversionFailure)
    }

    // Ensure that we can use a sandbox multiple times to call guest functions and that we dont run out of memory or have any other issues

    #[test]
    fn test_call_guest_functions_with_default_config_multiple_times() {
        let mut sandbox = ProtoWasmSandbox::default();

        sandbox
            .register(
                "GetTimeSinceBootMicrosecond",
                get_time_since_boot_microsecond,
            )
            .unwrap();

        let wasm_sandbox = sandbox.load_runtime().unwrap();
        let loaded_wasm_sandbox: LoadedWasmSandbox = {
            let mod_path = get_wasm_module_path("RunWasm.aot").unwrap();
            wasm_sandbox.load_module(mod_path)
        }
        .unwrap();

        call_funcs(loaded_wasm_sandbox, 500);
    }

    #[test]
    fn test_sandbox_use_on_different_threads() {
        let wasm_sandbox_queue = Arc::new(ArrayQueue::<WasmSandbox>::new(10));
        let loaded_wasm_sandbox_queue = Arc::new(ArrayQueue::<LoadedWasmSandbox>::new(10));

        // Create a queue of WasmSandbox instances
        for i in 0..10 {
            println!("Creating WasmSandbox instance {}", i);
            let mut sandbox = ProtoWasmSandbox::default();

            sandbox
                .register(
                    "GetTimeSinceBootMicrosecond",
                    get_time_since_boot_microsecond,
                )
                .unwrap();

            let wasm_sandbox = sandbox.load_runtime().unwrap();
            wasm_sandbox_queue.push(wasm_sandbox).unwrap();
            println!("Pushed WasmSandbox instance {}", i);
        }

        // Get the WasmSandbox instances from the queue and load the module on a new thread
        // then call a function and push the LoadedWasmSandbox instance to the loaded_wasm_sandbox_queue
        let thread_handles: Vec<_> = (0..10)
            .map(|i| {
                let wq = wasm_sandbox_queue.clone();
                let lwq = loaded_wasm_sandbox_queue.clone();

                thread::spawn(move || {
                    println!("Loading module on thread {}", i);
                    let wasm_sandbox = wq.pop().unwrap();
                    let loaded_wasm_sandbox: LoadedWasmSandbox = {
                        let mod_path = get_wasm_module_path("RunWasm.aot").unwrap();
                        wasm_sandbox.load_module(mod_path)
                    }
                    .unwrap();
                    println!("Calling function on thread {}", i);
                    let lws = call_funcs(loaded_wasm_sandbox, 1);
                    lwq.push(lws).unwrap();
                    println!("Pushed LoadedWasmSandbox instance to queue on thread {}", i)
                })
            })
            .collect::<Vec<_>>();

        for handle in thread_handles {
            handle.join().unwrap();
        }

        // Get the LoadedWasmSandbox instances from the queue and call a function on a new thread, then unload the module and
        // push the WasmSandbox instance back to the wasm_sandbox_queue

        let thread_handles: Vec<_> = (0..10)
            .map(|i| {
                let wq = wasm_sandbox_queue.clone();
                let lwq = loaded_wasm_sandbox_queue.clone();

                thread::spawn(move || {
                    println!("Popping sandbox on thread {}", i);
                    let loaded_wasm_sandbox = lwq.pop().unwrap();
                    println!("Calling funcs on thread {}", i);
                    let lws = call_funcs(loaded_wasm_sandbox, 1);
                    println!("Unloading module on thread {}", i);
                    let ws = lws.unload_module().unwrap();
                    println!("Pusing WasmSandbox on thread {}", i);
                    wq.push(ws).unwrap();
                })
            })
            .collect::<Vec<_>>();

        for handle in thread_handles {
            handle.join().unwrap();
        }

        // Now get the sandbox back from the queue and load the module and call a function
        // this time we will load the .wasm version of the module rather than the .aot version

        let thread_handles: Vec<_> = (0..10)
            .map(|i| {
                let wq = wasm_sandbox_queue.clone();

                thread::spawn(move || {
                    println!("Popping WasmSandbox on thread {}", i);
                    let wasm_sandbox = wq.pop().unwrap();
                    println!("Loading module on thread {}", i);
                    let loaded_wasm_sandbox: LoadedWasmSandbox = {
                        let mod_path = get_wasm_module_path("RunWasm.aot").unwrap();
                        wasm_sandbox.load_module(mod_path)
                    }
                    .unwrap();
                    println!("Calling function on thread {}", i);
                    call_funcs(loaded_wasm_sandbox, 1);
                })
            })
            .collect::<Vec<_>>();

        for handle in thread_handles {
            handle.join().unwrap();
        }
    }

    #[test]
    fn test_call_guest_functions_with_custom_config_multiple_times() {
        let mut sandbox = SandboxBuilder::new()
            .with_guest_scratch_size(32 * 1024)
            .build()
            .unwrap();

        sandbox
            .register(
                "GetTimeSinceBootMicrosecond",
                get_time_since_boot_microsecond,
            )
            .unwrap();

        let wasm_sandbox = sandbox.load_runtime().unwrap();

        let loaded_wasm_sandbox: LoadedWasmSandbox = {
            let mod_path = get_wasm_module_path("RunWasm.aot").unwrap();
            wasm_sandbox.load_module(mod_path)
        }
        .unwrap();

        call_funcs(loaded_wasm_sandbox, 1000);
    }

    #[test]
    fn test_call_host_func_with_vecbytes() {
        let host_func = |b: Vec<u8>, l: i32| {
            // get the C String from the vec of bytes

            let s = std::str::from_utf8(&b).unwrap();
            println!("Host function received buffer: {}", s);

            // check that s is the expected value if not return an error
            if s != "Hello World!" {
                return Err(new_error!("Unexpected value in buffer {}", s));
            }

            if l != 12 {
                return Err(new_error!("Unexpected length of buffer {}", l));
            }
            Ok(0i32)
        };

        let mut proto_wasm_sandbox = SandboxBuilder::new().build().unwrap();

        proto_wasm_sandbox
            .register("HostFuncWithBufferAndLength", host_func)
            .unwrap();

        let wasm_sandbox = proto_wasm_sandbox.load_runtime().unwrap();

        let mut loaded_wasm_sandbox: LoadedWasmSandbox = {
            let mod_path = get_wasm_module_path("HostFunction.aot").unwrap();
            wasm_sandbox.load_module(mod_path)
        }
        .unwrap();

        // Call a guest function that calls a host function that takes a buffer and a length

        let r: i32 = loaded_wasm_sandbox
            .call_guest_function("PassBufferAndLengthToHost", ())
            .unwrap();

        assert_eq!(r, 0);
    }

    #[test]
    fn test_call_host_func_with_bytechunks() {
        let host_func = |b: Vec<Bytes>, l: i32| {
            // get the C String from the vec of bytes

            let b = b.iter().flatten().cloned().collect::<Vec<_>>();
            let s = std::str::from_utf8(&b).unwrap();
            println!("Host function received buffer: {}", s);

            // check that s is the expected value if not return an error
            if s != "Hello World!" {
                return Err(new_error!("Unexpected value in buffer {}", s));
            }

            if l != 12 {
                return Err(new_error!("Unexpected length of buffer {}", l));
            }
            Ok(0i32)
        };

        let mut proto_wasm_sandbox = SandboxBuilder::new().build().unwrap();

        proto_wasm_sandbox
            .register("HostFuncWithBufferAndLength", host_func)
            .unwrap();

        let wasm_sandbox = proto_wasm_sandbox.load_runtime().unwrap();

        let mut loaded_wasm_sandbox: LoadedWasmSandbox = {
            let mod_path = get_wasm_module_path("HostFunction.aot").unwrap();
            wasm_sandbox.load_module(mod_path)
        }
        .unwrap();

        // Call a guest function that calls a host function that takes a buffer and a length

        let r: i32 = loaded_wasm_sandbox
            .call_guest_function("PassBufferAndLengthToHost", ())
            .unwrap();

        assert_eq!(r, 0);
    }

    #[test]
    fn test_load_module_fails_with_missing_host_function() {
        // HostFunction.aot imports "HostFuncWithBufferAndLength" from "env".
        // Loading it without registering that host function should fail
        // at instantiation time (linker.instantiate) because the import
        // cannot be satisfied.
        let proto_wasm_sandbox = SandboxBuilder::new().build().unwrap();

        let wasm_sandbox = proto_wasm_sandbox.load_runtime().unwrap();

        let result: std::result::Result<LoadedWasmSandbox, _> = {
            let mod_path = get_wasm_module_path("HostFunction.aot").unwrap();
            wasm_sandbox.load_module(mod_path)
        };

        let err = result.unwrap_err();
        let err_msg = format!("{:?}", err);
        assert!(
            err_msg.contains("HostFuncWithBufferAndLength"),
            "Error should mention the missing host function, got: {err_msg}"
        );
    }

    fn call_funcs(
        mut loaded_wasm_sandbox: LoadedWasmSandbox,
        iterations: i32,
    ) -> LoadedWasmSandbox {
        // Call a guest function that returns an int

        for i in 0..iterations {
            let result: i32 = loaded_wasm_sandbox
                .call_guest_function("CalcFib", 4i32)
                .unwrap();

            println!(
                "Got result: {:?} from the host function! iteration {}",
                result, i,
            );
        }

        // Call a guest function that returns a string

        for i in 0..iterations {
            let result: String = loaded_wasm_sandbox
                .call_guest_function(
                    "Echo",
                    "Message from Rust Example to Wasm Function".to_string(),
                )
                .unwrap();

            println!(
                "Got result: {:?} from the host function! iteration {}",
                result, i,
            );
        }

        for i in 0..iterations {
            let result: String = loaded_wasm_sandbox
                .call_guest_function(
                    "ToUpper",
                    "Message from Rust Example to WASM Function".to_string(),
                )
                .unwrap();

            println!(
                "Got result: {:?} from the host function! iteration {}",
                result, i,
            );

            assert_eq!(
                result,
                "MESSAGE FROM RUST EXAMPLE TO WASM FUNCTION".to_string()
            );
        }

        // Call a guest function that returns a size prefixed buffer

        for i in 0..iterations {
            let result: Vec<u8> = loaded_wasm_sandbox
                .call_guest_function("ReceiveByteArray", (vec![0x01, 0x02, 0x03], 3i32))
                .unwrap();

            println!(
                "Got result: {:?} from the host function! iteration {}",
                result, i,
            );
        }

        // The same, but using ByteChunks instead of VecBytes

        for i in 0..iterations {
            let result: Vec<Bytes> = loaded_wasm_sandbox
                .call_guest_function(
                    "ReceiveByteArray",
                    (
                        vec![
                            Bytes::from_owner(vec![0x01, 0x02]),
                            Bytes::from_owner(vec![0x03]),
                        ],
                        3i32,
                    ),
                )
                .unwrap();

            println!(
                "Got result: {:?} from the host function! iteration {}",
                result, i,
            );
        }

        // Call a guest function that Prints a string using HostPrint Host function

        for i in 0..iterations {
            loaded_wasm_sandbox
                .call_guest_function::<()>(
                    "Print",
                    "Message from Rust Example to Wasm Function\n".to_string(),
                )
                .unwrap();

            println!("Called the host function! iteration {}", i,);
        }

        // Call a guest function that calls prints a string constant using printf

        for i in 0..iterations {
            loaded_wasm_sandbox
                .call_guest_function::<()>("PrintHelloWorld", ())
                .unwrap();

            println!("Called the host function! iteration {}", i,);
        }

        loaded_wasm_sandbox
    }

    // Runs only in builds with `WIT_WORLD` set, through `just examples-components`.
    #[cfg(component)]
    mod component {
        use hyperlight_common::flatbuffer_wrappers::guest_error::ErrorCode;

        use super::*;

        mod bindings {
            hyperlight_component_macro::host_bindgen!({
                path: "../tests/rust_guests/component_sample/wit/component-world.wasm",
            });
        }

        use bindings::component_sample::example::{Adder, ExampleExports};

        struct State;

        impl bindings::component_sample::example::Host<hyperlight_common::component::Negative> for State {
            fn r#print(&mut self, _message: String) {}

            fn r#host_function(&mut self, input: String) -> String {
                input
            }
        }

        #[allow(refining_impl_trait)]
        impl
            bindings::component_sample::example::ExampleImports<
                hyperlight_common::component::Negative,
            > for State
        {
            type Host = State;

            fn r#host(&mut self) -> &mut Self {
                self
            }
        }

        /// Calling a function that the loaded component does not export
        /// returns an error without poisoning the sandbox.
        #[test]
        fn missing_export_returns_an_error() -> Result<()> {
            let mut proto = SandboxBuilder::new()
                .with_guest_scratch_size(100 * 1024 * 1024)
                .build()?;
            let rt = bindings::register_host_functions(&mut proto, State)?;

            // The greeter component imports the `host` interface of the
            // `example` world, but exports `greeter` instead of `adder`.
            let sb = proto
                .load_runtime()?
                .load_module(get_wasm_module_path("greeter_sample.aot")?)?;
            let mut wrapped = bindings::ExampleSandbox::new(sb, rt);
            let error = ExampleExports::adder(&mut wrapped)
                .add(1, 2)
                .unwrap_err()
                .downcast::<HyperlightError>()
                .unwrap();

            let HyperlightError::GuestError(code, message) = error else {
                panic!("expected a guest error, got: {error:?}");
            };

            assert_eq!(code, ErrorCode::GuestFunctionNotFound);
            assert_eq!(
                message,
                "the loaded component does not export component-sample:example/adder#add"
            );

            assert!(!wrapped.sb.with_sync(|sb| sb.status())?.is_poisoned());
            Ok(())
        }
    }
}
