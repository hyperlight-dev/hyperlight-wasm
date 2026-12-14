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

//! The stream bridge that the component glue names in `State::stream_bridge`.
//!
//! Wasmtime keeps component streams and futures in its store, and Hyperlight carries them
//! across calls as its own readers. The glue converts them at each call:
//!
//! * [`stream_from_hl`] and [`future_from_hl`] turn the Hyperlight readers that come from the
//!   host into Wasmtime readers, whose producers read the Hyperlight ones.
//! * [`stream_to_hl`] and [`future_to_hl`] turn the Wasmtime readers that go to the host into
//!   Hyperlight readers, whose writers Wasmtime consumers fill. Wasmtime can queue such a pipe
//!   without a wake, for example after the call that returned the reader, so they wake the event
//!   loop.
//!
//! The conversions panic only when an invariant breaks, such as a store without concurrency
//! support.

use alloc::boxed::Box;
use core::any::{Any, TypeId};
use core::future::Future;
use core::pin::{pin, Pin};
use core::task::{Context, Poll};

use hyperlight_common::{future as hl_future, stream as hl_stream};
use wasmtime::component::{
    Destination, FutureConsumer, Lift, Lower, Source, StreamConsumer, StreamProducer, StreamResult,
};
// The glue names its stream and future types through this module.
pub(crate) use wasmtime::component::{FutureReader, StreamReader};
use wasmtime::{AsContextMut, StoreContextMut};

use super::concurrent;

/// Produces the bytes of a Wasmtime stream from a Hyperlight reader.
///
/// It never buffers bytes in Wasmtime, so [`stream_to_hl`] can give back the Hyperlight reader
/// without losing any.
struct HlStreamProducer {
    reader: hl_stream::StreamReader<u8>,
}

impl<D: 'static> StreamProducer<D> for HlStreamProducer {
    type Item = u8;
    type Buffer = Option<u8>;

    /// Read the Hyperlight reader straight into the buffer of the stream's reader.
    fn poll_produce<'a>(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, D>,
        dst: Destination<'a, Self::Item, Self::Buffer>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        // A host reader has no buffer of its own, so it reads up to a window.
        let cap = dst
            .remaining(&mut store)
            .unwrap_or(hl_stream::DEFAULT_WINDOW.get() as usize);

        if cap == 0 {
            return Poll::Ready(Ok(StreamResult::Completed));
        }

        let mut dst = dst.as_direct(store, cap);
        let read = pin!(self.get_mut().reader.read(dst.remaining())).poll(cx);

        match read {
            Poll::Ready(Ok(0) | Err(_)) => Poll::Ready(Ok(StreamResult::Dropped)),
            Poll::Ready(Ok(cnt)) => {
                dst.mark_written(cnt);
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Poll::Pending if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
            Poll::Pending => Poll::Pending,
        }
    }

    /// Give back the Hyperlight reader when `ty` is its type.
    fn try_into(me: Pin<Box<Self>>, ty: TypeId) -> Result<Box<dyn Any>, Pin<Box<Self>>> {
        if ty == TypeId::of::<hl_stream::StreamReader<u8>>() {
            return Ok(Box::new(Pin::into_inner(me).reader));
        }

        Err(me)
    }
}

/// Writes the bytes of a Wasmtime stream to a Hyperlight writer.
struct HlStreamConsumer {
    writer: hl_stream::StreamWriter<u8>,
}

impl<D: 'static> StreamConsumer<D> for HlStreamConsumer {
    type Item = u8;

    /// Write the buffer of the stream's writer straight to the Hyperlight writer.
    fn poll_consume(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        store: StoreContextMut<D>,
        src: Source<'_, Self::Item>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let mut src = src.as_direct(store);
        let write = pin!(self.get_mut().writer.write(src.remaining())).poll(cx);

        match write {
            Poll::Ready(Ok(cnt)) => {
                src.mark_read(cnt);
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Poll::Ready(Err(_)) => Poll::Ready(Ok(StreamResult::Dropped)),
            Poll::Pending if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// Writes the value of a Wasmtime future to a Hyperlight writer.
struct HlFutureConsumer<T> {
    /// The writer, until the value is written.
    writer: Option<hl_future::FutureWriter<T>>,
}

impl<D: 'static, T: Lift + Send + Sync + 'static> FutureConsumer<D> for HlFutureConsumer<T> {
    type Item = T;

    /// Take the value from the source and write it to the Hyperlight writer.
    fn poll_consume(
        self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        mut store: StoreContextMut<D>,
        mut src: Source<'_, Self::Item>,
        _finish: bool,
    ) -> Poll<wasmtime::Result<()>> {
        let mut value = None;
        src.read(&mut store, &mut value)?;

        if let (Some(value), Some(writer)) = (value, self.get_mut().writer.take()) {
            // A failed write leaves the host a closed or aborted future, which it already handles.
            let _ = writer.write(value);
        }

        Poll::Ready(Ok(()))
    }
}

/// Return a Wasmtime reader of the stream that the Hyperlight `reader` reads.
pub(crate) fn stream_from_hl(
    store: impl AsContextMut,
    reader: hl_stream::StreamReader<u8>,
) -> StreamReader<u8> {
    StreamReader::new(store, HlStreamProducer { reader })
        .expect("the component store should support concurrency")
}

/// Return a Hyperlight reader of the stream that the Wasmtime `reader` reads.
pub(crate) fn stream_to_hl(
    mut store: impl AsContextMut,
    reader: StreamReader<u8>,
) -> hl_stream::StreamReader<u8> {
    let reader = match reader.try_into::<hl_stream::StreamReader<u8>>(&mut store) {
        Ok(reader) => return reader,
        Err(reader) => reader,
    };

    let (hl_reader, writer) = hl_stream::new();

    reader
        .pipe(store, HlStreamConsumer { writer })
        .expect("a stream from the component should be open");

    concurrent::EVENT_LOOP.wake();
    hl_reader
}

/// Return a Wasmtime reader of the future that the Hyperlight `reader` reads.
///
/// A failed read of `reader` traps the component, since a component future cannot end without
/// a value.
pub(crate) fn future_from_hl<T: Lower + Lift + Send + Sync + 'static>(
    store: impl AsContextMut,
    reader: hl_future::FutureReader<T>,
) -> FutureReader<T> {
    let value = async move {
        reader.await.map_err(|error| {
            wasmtime::format_err!("failed to read a future from the host: {error}")
        })
    };

    FutureReader::new(store, value).expect("the component store should support concurrency")
}

/// Return a Hyperlight reader of the future that the Wasmtime `reader` reads.
///
/// A consumer writes the value to a new Hyperlight future, whose reader this returns.
pub(crate) fn future_to_hl<T: Lift + Send + Sync + 'static>(
    store: impl AsContextMut,
    reader: FutureReader<T>,
) -> hl_future::FutureReader<T> {
    let (hl_reader, writer) = hl_future::new();
    let consumer = HlFutureConsumer {
        writer: Some(writer),
    };

    reader
        .pipe(store, consumer)
        .expect("a future from the component should be open");

    concurrent::EVENT_LOOP.wake();
    hl_reader
}
