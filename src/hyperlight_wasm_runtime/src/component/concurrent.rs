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

//! Runs component code on Wasmtime fibers, in builds with `component_model_async`.
//!
//! Async imports need concurrent host functions, such as the stubs that [`stub_async_import`]
//! defines, and once a component imports one, Wasmtime only instantiates it and calls its
//! exports asynchronously. This module does so for every component, so a build has a single
//! path, and [`block_on`] drives each call to completion.
//!
//! [`super::concurrent_disabled`] has the same functions for builds without the feature, except
//! the stubs: worlds with async functions need the feature.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::task::Wake;
use core::future::{self, Future};
use core::pin::pin;
use core::sync::atomic::{AtomicBool, Ordering};
use core::task::{Context, Poll, Waker};

use hyperlight_common::flatbuffer_wrappers::guest_error::ErrorCode;
use hyperlight_guest::error::{HyperlightGuestError, Result};
use wasmtime::component::{
    Component, ComponentNamedList, Instance, Lift, Linker, LinkerInstance, Lower, TypedFunc,
};
use wasmtime::Store;

use crate::map_wasmtime_error;

/// Instantiate `component` in `store`, with the imports that `linker` defines.
///
/// The start functions of the component run on a fiber.
pub(crate) fn instantiate(
    linker: &Linker<()>,
    store: &mut Store<()>,
    component: &Component,
) -> Result<Instance> {
    block_on(linker.instantiate_async(store, component))?.map_err(map_wasmtime_error)
}

/// Call `func` in `store` with `params`, and return its results.
///
/// The call runs on a fiber, in Wasmtime's event loop, and returns when the export returns.
pub(crate) fn call<Params, Return>(
    func: &TypedFunc<Params, Return>,
    store: &mut Store<()>,
    params: Params,
) -> Result<Return>
where
    Params: ComponentNamedList + Lower,
    Return: ComponentNamedList + Lift + 'static,
{
    block_on(func.call_async(store, params))?.map_err(map_wasmtime_error)
}

/// Define `name` in `linker` as a stub of the async import `import`, which fails each call.
///
/// The glue can't forward async imports to the host yet. Wasmtime only accepts a concurrent host
/// function for an async import, and checks only that when it instantiates a component, so this
/// untyped stub fits any signature. A call fails with an error that names `import`, which traps
/// the component.
// Only the glue of a world with async imports calls it.
#[allow(dead_code)]
pub(crate) fn stub_async_import(
    linker: &mut LinkerInstance<'_, ()>,
    name: &str,
    import: &'static str,
) -> wasmtime::Result<()> {
    linker.func_new_concurrent(name, move |_, _, _, _| {
        Box::pin(future::ready(Err(wasmtime::format_err!(
            "async import {import} is not supported"
        ))))
    })
}

/// Poll `future` until it completes, on the stack of the guest call.
///
/// The guest runs nothing else while it handles a call, so the loop:
fn block_on<F: Future>(future: F) -> Result<F::Output> {
    let mut future = pin!(future);
    let woken = Arc::new(WakeFlag(AtomicBool::new(false)));
    let waker = Waker::from(Arc::clone(&woken));
    let mut cx = Context::from_waker(&waker);

    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return Ok(output);
        }

        if !woken.take() {
            return Err(HyperlightGuestError::new(
                ErrorCode::GuestError,
                String::from("the component deadlocked"),
            ));
        }
    }
}

/// Whether a future woke the [`block_on`] waker since its last poll.
struct WakeFlag(AtomicBool);

impl WakeFlag {
    /// Clear the flag, and return whether it was set.
    fn take(&self) -> bool {
        self.0.swap(false, Ordering::Acquire)
    }
}

impl Wake for WakeFlag {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.store(true, Ordering::Release);
    }
}
