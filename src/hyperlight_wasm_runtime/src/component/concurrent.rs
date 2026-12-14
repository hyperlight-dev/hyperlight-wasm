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
//! Wasmtime's event loop runs only while something polls it, but a stream or future that
//! passes through the component can need it after the call that created it has returned, for
//! example when the host completes a future that the component handed back to it. So every poll
//! of the loop uses the same [`EventLoopWaker`], and a wake between calls spawns a
//! [`pump`](EventLoop::pump) task that runs the loop until it waits on the host again. Wasmtime
//! queues some work without a wake, such as the pipes of the readers that the stream bridge
//! returns to the host, so the bridge wakes the loop with [`EventLoop::wake`].
//!
//! [`super::concurrent_disabled`] has the same functions for builds without the feature, except
//! the stubs: worlds with async functions need the feature.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::task::Wake;
use core::future::{self, Future};
use core::pin::{pin, Pin};
use core::sync::atomic::{AtomicBool, Ordering};
use core::task::{Context, Poll, Waker};

use hyperlight_common::flatbuffer_wrappers::guest_error::ErrorCode;
use hyperlight_guest::error::{HyperlightGuestError, Result};
use wasmtime::component::{
    Component, ComponentNamedList, Instance, Lift, Linker, LinkerInstance, Lower, TypedFunc,
};
use wasmtime::Store;

use super::CUR_STORE;
use crate::map_wasmtime_error;

/// The event loop of the loaded component.
pub(crate) static EVENT_LOOP: EventLoop = EventLoop::new();

/// Instantiate `component` in `store`, with the imports that `linker` defines.
///
/// The start functions of the component run on a fiber. Then [`drain`] runs the work that they
/// left to the event loop.
pub(crate) fn instantiate(
    linker: &Linker<()>,
    store: &mut Store<()>,
    component: &Component,
) -> Result<Instance> {
    let inst = block_on(linker.instantiate_async(&mut *store, component))?;

    drain(store);
    Ok(inst)
}

/// Call `func` in `store` with `params`, and return its results.
///
/// The call runs on a fiber, in Wasmtime's event loop, and returns when the export returns.
/// Then [`drain`] runs the work that it left to the loop, such as guest tasks that outlive it.
pub(crate) fn call<Params, Return>(
    func: &TypedFunc<Params, Return>,
    store: &mut Store<()>,
    params: Params,
) -> Result<Return>
where
    Params: ComponentNamedList + Lower,
    Return: ComponentNamedList + Lift + 'static,
{
    let ret = block_on(func.call_async(&mut *store, params))?;

    drain(store);
    Ok(ret)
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

/// Poll `future` until it completes, on the stack of the guest call, and map its Wasmtime error.
///
/// The guest runs nothing else while it handles a call, so a future that [`EventLoop::run`]
/// leaves pending waits on the host, which waits on the call: the component deadlocked.
fn block_on<T>(future: impl Future<Output = wasmtime::Result<T>>) -> Result<T> {
    match EVENT_LOOP.run(pin!(future)) {
        Poll::Ready(output) => output.map_err(map_wasmtime_error),
        Poll::Pending => Err(HyperlightGuestError::new(
            ErrorCode::GuestError,
            String::from("the component deadlocked"),
        )),
    }
}

/// Run the event loop of `store` until it waits on the host, and log a failed run.
fn drain(store: &mut Store<()>) {
    let events = pin!(store.run_concurrent(async |_| future::pending::<()>().await));

    if let Poll::Ready(Err(e)) = EVENT_LOOP.run(events) {
        tracing::error!("the component event loop failed: {e}");
    }
}

/// Whether something polls an event loop, and whether it needs another poll.
///
/// A wake during a [`run`](Self::run) makes it poll again. A wake between runs schedules a
/// [`pump`](Self::pump), unless one is already scheduled.
pub(crate) struct EventLoop {
    /// Whether [`run`](Self::run) is polling a future.
    running: AtomicBool,
    /// Whether the loop woke since [`run`](Self::run) last polled.
    woken: AtomicBool,
    /// Whether a [`pump`](Self::pump) task is spawned and has not started yet.
    scheduled: AtomicBool,
}

impl EventLoop {
    /// An event loop that nothing polls or wakes.
    const fn new() -> Self {
        Self {
            running: AtomicBool::new(false),
            woken: AtomicBool::new(false),
            scheduled: AtomicBool::new(false),
        }
    }

    /// Poll `future` with the [`EventLoopWaker`] until it completes or waits on the host.
    fn run<F: Future>(&self, mut future: Pin<&mut F>) -> Poll<F::Output> {
        let waker = Waker::from(Arc::new(EventLoopWaker));
        let mut cx = Context::from_waker(&waker);

        self.running.store(true, Ordering::Release);
        self.woken.store(false, Ordering::Release);

        let poll = loop {
            let poll = future.as_mut().poll(&mut cx);

            if poll.is_ready() || !self.woken.swap(false, Ordering::AcqRel) {
                break poll;
            }
        };

        self.running.store(false, Ordering::Release);
        poll
    }

    /// Wake the loop: make the current [`run`](Self::run) poll again, or schedule a
    /// [`pump`](Self::pump).
    pub(crate) fn wake(&'static self) {
        if self.running.load(Ordering::Acquire) {
            self.woken.store(true, Ordering::Release);
            return;
        }

        if !self.scheduled.swap(true, Ordering::AcqRel) {
            hyperlight_guest::task::spawn(async move { self.pump() });
        }
    }

    /// Run the event loop of the loaded component until it waits on the host again.
    ///
    /// A wake between calls spawns it as a Hyperlight task. Hyperlight runs tasks only after the
    /// guest function or progress turn that it handles, so the store is free. The task ends with
    /// the run, so no task stays behind to block snapshots.
    fn pump(&self) {
        self.scheduled.store(false, Ordering::Release);

        if let Some(store) = CUR_STORE.lock().as_mut() {
            drain(store);
        }
    }
}

/// The waker of every poll of the event loop, which wakes [`EVENT_LOOP`].
///
/// A wake between runs comes from the host, such as a write to a stream that the component reads.
struct EventLoopWaker;

impl Wake for EventLoopWaker {
    fn wake(self: Arc<Self>) {
        EVENT_LOOP.wake();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        EVENT_LOOP.wake();
    }
}
