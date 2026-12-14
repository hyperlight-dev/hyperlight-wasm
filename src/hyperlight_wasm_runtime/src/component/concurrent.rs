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
//! returns to the host, so the bridge wakes the loop with [`wake_event_loop`].
//!
//! A call of an async export returns a future of its result, so the call can outlive the guest
//! function that starts it. [`call_async`] spawns a Wasmtime task that awaits the call and
//! writes its result to a Hyperlight future. The writers wait in [`RESULTS`], outside the store,
//! so a failed run of the loop, such as a trap, can drop them, and the host's awaits fail instead
//! of hanging.
//!
//! [`super::concurrent_disabled`] has the same functions for builds without the feature, except
//! the stubs and [`call_async`]: worlds with async functions need the feature.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::task::Wake;
use core::any::Any;
use core::future::{self, Future};
use core::mem;
use core::pin::{pin, Pin};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use core::task::{Context, Poll, Waker};

use hyperlight_common::flatbuffer_wrappers::guest_error::ErrorCode;
use hyperlight_common::future as hl_future;
use hyperlight_guest::error::{HyperlightGuestError, Result};
use spin::Mutex;
use wasmtime::component::{
    Accessor, AccessorTask, Component, ComponentNamedList, Instance, Lift, Linker, LinkerInstance,
    Lower, TypedFunc, TypedFuncCallConcurrent,
};
use wasmtime::Store;

use super::CUR_STORE;
use crate::map_wasmtime_error;

/// The event loop of the loaded component.
static EVENT_LOOP: EventLoop = EventLoop::new();

/// The result futures of the pending async export calls.
static RESULTS: PendingResults = PendingResults::new();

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
// The glue of a world whose exports are all async doesn't call it.
#[allow(dead_code)]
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

/// Start a call of the async export `func` in `store` with `params`, and return a future of its
/// result, which `result` extracts from the return values of `func`.
// Only the glue of a world with async exports calls it.
#[allow(dead_code)]
pub(crate) fn call_async<Params, Return, T>(
    func: &TypedFunc<Params, Return>,
    store: &mut Store<()>,
    params: Params,
    result: impl FnOnce(Return) -> T + Send + 'static,
) -> Result<hl_future::FutureReader<T>>
where
    Params: ComponentNamedList + Lower + 'static,
    Return: ComponentNamedList + Lift + 'static,
    T: Send + 'static,
{
    let call = func
        .start_call_concurrent(&mut *store, params)
        .map_err(map_wasmtime_error)?;

    let (reader, writer) = hl_future::new();

    let key = RESULTS.insert(writer);
    let task = AsyncCall {
        func: *func,
        call,
        key,
        result,
    };

    store.spawn(task).map_err(map_wasmtime_error)?;
    drain(store);
    Ok(reader)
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

/// Wake the event loop, for work that Wasmtime queues without a wake, such as a pipe to the host.
pub(crate) fn wake_event_loop() {
    EVENT_LOOP.wake();
}

/// Poll `future` until it completes, on the stack of the guest call, and map its Wasmtime error.
///
/// The guest runs nothing else while it handles a call, so a future that [`EventLoop::run`]
/// leaves pending waits on the host, which waits on the call: the component deadlocked.
///
/// A failed future aborts the pending results, as a failed [`drain`] does. The loop runs every
/// task while it polls, so the failure, such as a trap, can come from a pending async export,
/// and a trap leaves the store unable to finish any call.
fn block_on<T>(future: impl Future<Output = wasmtime::Result<T>>) -> Result<T> {
    match EVENT_LOOP.run(pin!(future)) {
        Poll::Ready(Ok(output)) => Ok(output),
        Poll::Ready(Err(e)) => {
            RESULTS.abort();
            Err(map_wasmtime_error(e))
        }
        Poll::Pending => Err(HyperlightGuestError::new(
            ErrorCode::GuestError,
            String::from("the component deadlocked"),
        )),
    }
}

/// Run the event loop of `store` until it waits on the host.
///
/// A failed run, such as a trap, is logged, and aborts the pending results, which the store can't
/// finish anymore.
fn drain(store: &mut Store<()>) {
    let events = pin!(store.run_concurrent(async |_| future::pending::<()>().await));

    if let Poll::Ready(Err(e)) = EVENT_LOOP.run(events) {
        tracing::error!("the component event loop failed: {e}");
        RESULTS.abort();
    }
}

/// Whether something polls an event loop, and whether it needs another poll.
///
/// A wake during a [`run`](Self::run) makes it poll again. A wake between runs schedules a
/// [`pump`](Self::pump), unless one is already scheduled.
struct EventLoop {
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
    fn wake(&'static self) {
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

/// A Wasmtime task that awaits a call that [`call_async`] started, and writes the result that
/// `result` extracts to the future whose writer [`RESULTS`] keeps under `key`.
struct AsyncCall<Params, Return, F> {
    func: TypedFunc<Params, Return>,
    call: TypedFuncCallConcurrent<(), Params, Return>,
    key: u64,
    result: F,
}

impl<Params, Return, F, T> AccessorTask<()> for AsyncCall<Params, Return, F>
where
    Params: ComponentNamedList + Lower + 'static,
    Return: ComponentNamedList + Lift + 'static,
    F: FnOnce(Return) -> T + Send + 'static,
    T: Send + 'static,
{
    async fn run(self, accessor: &Accessor<()>) -> wasmtime::Result<()> {
        let ret = self
            .func
            .finish_call_concurrent(accessor, self.call)
            .await?;

        // A failed run may have aborted the future already. The task has nowhere to report a
        // failed write: a closed reader drops the value, and an oversized value aborts the future.
        if let Some(writer) = RESULTS.take::<T>(self.key) {
            let _ = writer.write((self.result)(ret));
        }

        Ok(())
    }
}

/// The writers of the result futures of the pending async export calls, by key.
///
/// A failed run of the event loop leaves its tasks in the store, which never polls or drops them
/// again, so the writers live here, where [`abort`](Self::abort) can drop them.
struct PendingResults {
    /// The key of the next writer, so keys are never reused.
    next: AtomicU64,
    writers: Mutex<BTreeMap<u64, Box<dyn Any + Send>>>,
}

impl PendingResults {
    /// No pending results.
    const fn new() -> Self {
        Self {
            next: AtomicU64::new(0),
            writers: Mutex::new(BTreeMap::new()),
        }
    }

    /// Keep `writer` until [`take`](Self::take) or [`abort`](Self::abort), and return its key.
    fn insert<T: Send + 'static>(&self, writer: hl_future::FutureWriter<T>) -> u64 {
        let key = self.next.fetch_add(1, Ordering::Relaxed);

        self.writers.lock().insert(key, Box::new(writer));
        key
    }

    /// Take the writer under `key`, unless [`abort`](Self::abort) dropped it.
    fn take<T: 'static>(&self, key: u64) -> Option<hl_future::FutureWriter<T>> {
        let writer = self.writers.lock().remove(&key)?;

        writer.downcast().ok().map(|writer| *writer)
    }

    /// Drop every writer, which aborts its future.
    fn abort(&self) {
        // Dropping a writer can wake its reader, so they drop outside the lock.
        let writers = mem::take(&mut *self.writers.lock());

        drop(writers);
    }
}
