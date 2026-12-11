/*
Copyright 2026 The Hyperlight Authors.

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

//! [`BlockOn`] for [`LoadedWasmSandbox`], which the generated component
//! bindings use to drive async calls.

use std::future::poll_fn;
use std::pin::pin;

use hyperlight_common::access::SyncHandle;
use hyperlight_host::sandbox::BlockOn;
use hyperlight_host::{HyperlightError, new_error};

use super::{Inner, LoadedWasmSandbox};

impl BlockOn for LoadedWasmSandbox {
    /// Drive the future that `work` returns until it completes, with
    /// [`Sandbox::run_until_with_self_access`](hyperlight_host::Sandbox::run_until_with_self_access),
    /// which also polls the host tasks and the guest's streams. `work` can call
    /// guest functions through its handle between awaits.
    ///
    /// Steps:
    /// 1. Take `inner` out into an `InnerGuard`, which puts it back when the
    ///    drive completes or its future is dropped.
    /// 2. Fail if `inner` held no owned sandbox: an outer drive has lent it.
    /// 3. Drive the inner sandbox, and keep the handle that lends it in
    ///    `inner`, so guest calls from `work` still reach it.
    /// 4. Lend `self` to `work` around each poll.
    async fn run_until<T, E, F>(
        &mut self,
        work: impl FnOnce(SyncHandle<Self>) -> F,
    ) -> std::result::Result<T, E>
    where
        F: Future<Output = std::result::Result<T, E>>,
        E: From<HyperlightError>,
    {
        let inner = self.inner.take();
        let mut guard = InnerGuard {
            sandbox: self,
            inner,
        };

        let InnerGuard {
            sandbox,
            inner: Some(Inner::Owned(inner)),
        } = &mut guard
        else {
            return Err(E::from(new_error!(
                "LoadedWasmSandbox does not support nested block_on or run_until"
            )));
        };

        inner
            .run_until_with_self_access(|handle| {
                sandbox.inner = Some(Inner::Lent(handle));
                lend(sandbox, work)
            })
            .await
    }
}

/// Holds what [`BlockOn::run_until`] takes out of a [`LoadedWasmSandbox`],
/// and puts it back on drop.
struct InnerGuard<'a> {
    /// The sandbox that `inner` goes back to.
    sandbox: &'a mut LoadedWasmSandbox,
    /// The sandbox's `inner`: its own inner sandbox, or the outer drive's
    /// handle when the drive is nested.
    inner: Option<Inner>,
}

impl Drop for InnerGuard<'_> {
    /// Put `inner` back. After a drive, this replaces the handle that the
    /// drive lent with the inner sandbox. After a failed nested drive, it puts
    /// back the outer drive's handle.
    fn drop(&mut self) {
        self.sandbox.inner = self.inner.take();
    }
}

/// Poll the future that `work` returns until it completes, and lend `sandbox`
/// to it through a [`SyncHandle`] around each poll.
async fn lend<F: Future>(
    sandbox: &mut LoadedWasmSandbox,
    work: impl FnOnce(SyncHandle<LoadedWasmSandbox>) -> F,
) -> F::Output {
    let handle = SyncHandle::new();
    let mut work = pin!(work(handle.clone()));

    poll_fn(|cx| handle.with(sandbox, || work.as_mut().poll(cx))).await
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::task::{Context, Waker};

    use examples_common::get_wasm_module_path;
    use hyperlight_host::HyperlightError;
    use hyperlight_host::sandbox::BlockOn;

    use super::LoadedWasmSandbox;
    use crate::Result;
    use crate::sandbox::proto_wasm_sandbox::ProtoWasmSandbox;

    /// The `GetTimeSinceBootMicrosecond` host function that `RunWasm.aot`
    /// imports.
    fn get_time_since_boot_microsecond() -> Result<i64> {
        let res = std::time::SystemTime::now()
            .duration_since(std::time::SystemTime::UNIX_EPOCH)?
            .as_micros();
        i64::try_from(res).map_err(HyperlightError::IntConversionFailure)
    }

    /// Load `RunWasm.aot`, whose `CalcFib(n)` returns the nth Fibonacci
    /// number, so `CalcFib(4)` returns 3.
    fn run_wasm_sandbox() -> LoadedWasmSandbox {
        let mut sandbox = ProtoWasmSandbox::default();

        sandbox
            .register(
                "GetTimeSinceBootMicrosecond",
                get_time_since_boot_microsecond,
            )
            .unwrap();

        let wasm_sandbox = sandbox.load_runtime().unwrap();
        let mod_path = get_wasm_module_path("RunWasm.aot").unwrap();

        wasm_sandbox.load_module(mod_path).unwrap()
    }

    #[test]
    fn block_on_calls_a_guest_function() {
        let mut sandbox = run_wasm_sandbox();

        let result = sandbox
            .block_on(|handle| async move {
                handle.get(|sandbox| sandbox.call_guest_function::<i32>("CalcFib", 4i32))
            })
            .unwrap();

        assert_eq!(result, 3);
    }

    #[test]
    fn nested_block_on_fails_and_keeps_the_outer_drive() {
        let mut sandbox = run_wasm_sandbox();

        let result = sandbox
            .block_on(|handle| async move {
                let nested = handle
                    .get(|sandbox| sandbox.block_on(|_| async { Ok::<(), HyperlightError>(()) }));

                let err = nested.unwrap_err();
                assert!(
                    err.to_string().contains("nested"),
                    "unexpected error: {err}"
                );

                handle.get(|sandbox| sandbox.call_guest_function::<i32>("CalcFib", 4i32))
            })
            .unwrap();

        assert_eq!(result, 3);
    }

    #[test]
    fn block_on_leaves_the_sandbox_usable() {
        let mut sandbox = run_wasm_sandbox();

        sandbox
            .block_on(|_| async { Ok::<(), HyperlightError>(()) })
            .unwrap();

        let result: i32 = sandbox.call_guest_function("CalcFib", 4i32).unwrap();

        assert_eq!(result, 3);
    }

    #[test]
    fn dropping_a_run_until_future_puts_the_sandbox_back() {
        let mut sandbox = run_wasm_sandbox();

        {
            let mut drive = pin!(sandbox.run_until(|_| std::future::pending::<Result<()>>()));
            let mut cx = Context::from_waker(Waker::noop());

            assert!(drive.as_mut().poll(&mut cx).is_pending());
        }

        let result: i32 = sandbox.call_guest_function("CalcFib", 4i32).unwrap();

        assert_eq!(result, 3);
    }
}
