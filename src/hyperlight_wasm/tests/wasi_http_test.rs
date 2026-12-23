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

//! Runs the wasi:http `service` world of `wasi_http_sample`, whose handler echoes requests to
//! `/echo`, forwards requests to `/send` through the host's `client.send`, traps on `/trap`, and
//! greets other paths, after waiting with the host's `wait-for` on `/wait`.
//!
//! The guest runtime must be built for that world, so run with `WIT_WORLD` set to
//! `src/tests/rust_guests/wasi_http_sample/wit/wasi-http.wit`, `WIT_WORLD_NAME=service`, and
//! `--include-ignored`, as `just test-wasi-http` does.

extern crate alloc;

use std::assert_matches;
use std::sync::{Arc, Mutex};

use examples_common::get_wasm_module_path;
use hyperlight_common::access::SyncHandle;
use hyperlight_common::component::Negative;
use hyperlight_common::resource::BorrowedResourceGuard;
use hyperlight_host::future::{self, FutureReader};
use hyperlight_host::stream::{self, StreamError, StreamReader};
use hyperlight_wasm::{LoadedWasmSandbox, SandboxBuilder};
use tokio::sync::Barrier;

mod bindings {
    hyperlight_component_macro::host_bindgen!({
        wit: "../tests/rust_guests/wasi_http_sample/wit/wasi-http.wit",
        world: "service",
    });
}

use crate::bindings::wasi::cli::{self, Stderr, Stdin, Stdout};
use crate::bindings::wasi::clocks::monotonic_clock::Mark;
use crate::bindings::wasi::clocks::system_clock::Instant;
use crate::bindings::wasi::clocks::types::Duration;
use crate::bindings::wasi::clocks::{self, MonotonicClock, SystemClock};
use crate::bindings::wasi::http::types::{
    ErrorCode, FieldName, FieldValue, HeaderError, Method, RequestOptionsError, Scheme, StatusCode,
};
use crate::bindings::wasi::http::{self, Client, Handler, ServiceImports};
use crate::bindings::wasi::random::{Insecure, InsecureSeed, Random};

/// Header fields.
#[derive(Debug, PartialEq)]
struct Fields(Vec<(FieldName, FieldValue)>);

/// A request, with the parts that the guest handler uses.
struct Request {
    path_with_query: Option<String>,
    contents: StreamReader<u8>,
    trailers: FutureReader<Result<Option<Fields>, ErrorCode>>,
}

/// Request options, which the guest handler never creates.
struct RequestOptions;

/// A response, with the body and trailers that the guest gives to `response.new`.
struct Response {
    status_code: StatusCode,
    headers: Fields,
    contents: Option<StreamReader<u8>>,
    trailers: FutureReader<Result<Option<Fields>, ErrorCode>>,
}

/// The imports of the `service` world. Only the functions that the guest handler calls work.
#[derive(Default)]
struct Host {
    /// The durations that the guest waited for. A test clones it to check them.
    waits: Arc<Mutex<Vec<Duration>>>,
    /// Holds the waits of the guest until enough of them overlap.
    overlap: Option<Arc<Barrier>>,
}

impl cli::Types<Negative> for Host {}

impl Stdout<Negative, cli::types::ErrorCode> for Host {
    fn write_via_stream(
        &mut self,
        _: StreamReader<u8>,
    ) -> FutureReader<Result<(), cli::types::ErrorCode>> {
        unimplemented!()
    }
}

impl Stderr<Negative, cli::types::ErrorCode> for Host {
    fn write_via_stream(
        &mut self,
        _: StreamReader<u8>,
    ) -> FutureReader<Result<(), cli::types::ErrorCode>> {
        unimplemented!()
    }
}

impl Stdin<Negative, cli::types::ErrorCode> for Host {
    fn read_via_stream(
        &mut self,
    ) -> (
        StreamReader<u8>,
        FutureReader<Result<(), cli::types::ErrorCode>>,
    ) {
        unimplemented!()
    }
}

impl clocks::Types<Negative> for Host {}

impl MonotonicClock<Negative, Duration> for Host {
    fn now(&mut self) -> Mark {
        unimplemented!()
    }

    fn get_resolution(&mut self) -> Duration {
        unimplemented!()
    }

    async fn wait_until(_: SyncHandle<Self>, _: Mark) {
        unimplemented!()
    }

    /// Record `how_long`, and return without waiting for it, but only once enough calls overlap.
    async fn wait_for(sh: SyncHandle<Self>, how_long: Duration) {
        let overlap = sh.get(|host| {
            host.waits.lock().unwrap().push(how_long);
            host.overlap.clone()
        });

        if let Some(overlap) = overlap {
            overlap.wait().await;
        }
    }
}

impl SystemClock<Negative, Duration> for Host {
    fn now(&mut self) -> Instant {
        unimplemented!()
    }

    fn get_resolution(&mut self) -> Duration {
        unimplemented!()
    }
}

impl http::types::Fields<Negative> for Host {
    type T = Fields;

    fn new(&mut self) -> Fields {
        Fields(Vec::new())
    }

    fn from_list(&mut self, entries: Vec<(FieldName, FieldValue)>) -> Result<Fields, HeaderError> {
        Ok(Fields(entries))
    }

    fn get(&mut self, _: BorrowedResourceGuard<'_, Fields>, _: FieldName) -> Vec<FieldValue> {
        unimplemented!()
    }

    fn has(&mut self, _: BorrowedResourceGuard<'_, Fields>, _: FieldName) -> bool {
        unimplemented!()
    }

    fn set(
        &mut self,
        _: BorrowedResourceGuard<'_, Fields>,
        _: FieldName,
        _: Vec<FieldValue>,
    ) -> Result<(), HeaderError> {
        unimplemented!()
    }

    fn delete(
        &mut self,
        _: BorrowedResourceGuard<'_, Fields>,
        _: FieldName,
    ) -> Result<(), HeaderError> {
        unimplemented!()
    }

    fn get_and_delete(
        &mut self,
        _: BorrowedResourceGuard<'_, Fields>,
        _: FieldName,
    ) -> Result<Vec<FieldValue>, HeaderError> {
        unimplemented!()
    }

    fn append(
        &mut self,
        _: BorrowedResourceGuard<'_, Fields>,
        _: FieldName,
        _: FieldValue,
    ) -> Result<(), HeaderError> {
        unimplemented!()
    }

    fn copy_all(&mut self, _: BorrowedResourceGuard<'_, Fields>) -> Vec<(FieldName, FieldValue)> {
        unimplemented!()
    }

    fn clone(&mut self, _: BorrowedResourceGuard<'_, Fields>) -> Fields {
        unimplemented!()
    }
}

impl http::types::Request<Negative, Fields, RequestOptions> for Host {
    type T = Request;

    fn new(
        &mut self,
        _: Fields,
        _: Option<StreamReader<u8>>,
        _: FutureReader<Result<Option<Fields>, ErrorCode>>,
        _: Option<RequestOptions>,
    ) -> (Request, FutureReader<Result<(), ErrorCode>>) {
        unimplemented!()
    }

    fn get_method(&mut self, _: BorrowedResourceGuard<'_, Request>) -> Method {
        unimplemented!()
    }

    fn set_method(&mut self, _: BorrowedResourceGuard<'_, Request>, _: Method) -> Result<(), ()> {
        unimplemented!()
    }

    fn get_path_with_query(&mut self, self_: BorrowedResourceGuard<'_, Request>) -> Option<String> {
        self_.path_with_query.clone()
    }

    fn set_path_with_query(
        &mut self,
        _: BorrowedResourceGuard<'_, Request>,
        _: Option<String>,
    ) -> Result<(), ()> {
        unimplemented!()
    }

    fn get_scheme(&mut self, _: BorrowedResourceGuard<'_, Request>) -> Option<Scheme> {
        unimplemented!()
    }

    fn set_scheme(
        &mut self,
        _: BorrowedResourceGuard<'_, Request>,
        _: Option<Scheme>,
    ) -> Result<(), ()> {
        unimplemented!()
    }

    fn get_authority(&mut self, _: BorrowedResourceGuard<'_, Request>) -> Option<String> {
        unimplemented!()
    }

    fn set_authority(
        &mut self,
        _: BorrowedResourceGuard<'_, Request>,
        _: Option<String>,
    ) -> Result<(), ()> {
        unimplemented!()
    }

    fn get_options(&mut self, _: BorrowedResourceGuard<'_, Request>) -> Option<RequestOptions> {
        unimplemented!()
    }

    fn get_headers(&mut self, _: BorrowedResourceGuard<'_, Request>) -> Fields {
        unimplemented!()
    }

    fn consume_body(
        &mut self,
        request: Request,
        _: FutureReader<Result<(), ErrorCode>>,
    ) -> (
        StreamReader<u8>,
        FutureReader<Result<Option<Fields>, ErrorCode>>,
    ) {
        (request.contents, request.trailers)
    }
}

impl http::types::RequestOptions<Negative, Duration> for Host {
    type T = RequestOptions;

    fn new(&mut self) -> RequestOptions {
        unimplemented!()
    }

    fn get_connect_timeout(
        &mut self,
        _: BorrowedResourceGuard<'_, RequestOptions>,
    ) -> Option<Duration> {
        unimplemented!()
    }

    fn set_connect_timeout(
        &mut self,
        _: BorrowedResourceGuard<'_, RequestOptions>,
        _: Option<Duration>,
    ) -> Result<(), RequestOptionsError> {
        unimplemented!()
    }

    fn get_first_byte_timeout(
        &mut self,
        _: BorrowedResourceGuard<'_, RequestOptions>,
    ) -> Option<Duration> {
        unimplemented!()
    }

    fn set_first_byte_timeout(
        &mut self,
        _: BorrowedResourceGuard<'_, RequestOptions>,
        _: Option<Duration>,
    ) -> Result<(), RequestOptionsError> {
        unimplemented!()
    }

    fn get_between_bytes_timeout(
        &mut self,
        _: BorrowedResourceGuard<'_, RequestOptions>,
    ) -> Option<Duration> {
        unimplemented!()
    }

    fn set_between_bytes_timeout(
        &mut self,
        _: BorrowedResourceGuard<'_, RequestOptions>,
        _: Option<Duration>,
    ) -> Result<(), RequestOptionsError> {
        unimplemented!()
    }

    fn clone(&mut self, _: BorrowedResourceGuard<'_, RequestOptions>) -> RequestOptions {
        unimplemented!()
    }
}

impl http::types::Response<Negative, Fields> for Host {
    type T = Response;

    fn new(
        &mut self,
        headers: Fields,
        contents: Option<StreamReader<u8>>,
        trailers: FutureReader<Result<Option<Fields>, ErrorCode>>,
    ) -> (Response, FutureReader<Result<(), ErrorCode>>) {
        let response = Response {
            status_code: 200,
            headers,
            contents,
            trailers,
        };

        // The test reads the body itself, so there is no transmission to fail.
        let (transmitted, writer) = future::new();
        writer.write(Ok(())).unwrap();

        (response, transmitted)
    }

    fn get_status_code(&mut self, _: BorrowedResourceGuard<'_, Response>) -> StatusCode {
        unimplemented!()
    }

    fn set_status_code(
        &mut self,
        _: BorrowedResourceGuard<'_, Response>,
        _: StatusCode,
    ) -> Result<(), ()> {
        unimplemented!()
    }

    fn get_headers(&mut self, _: BorrowedResourceGuard<'_, Response>) -> Fields {
        unimplemented!()
    }

    fn consume_body(
        &mut self,
        _: Response,
        _: FutureReader<Result<(), ErrorCode>>,
    ) -> (
        StreamReader<u8>,
        FutureReader<Result<Option<Fields>, ErrorCode>>,
    ) {
        unimplemented!()
    }
}

impl http::Types<Negative, Duration> for Host {}

impl Client<Negative, ErrorCode, Request, Response> for Host {
    /// Accept `request` with a `202` response without a body, whose `x-path` header holds the path
    /// of `request`.
    async fn send(_: SyncHandle<Self>, request: Request) -> Result<Response, ErrorCode> {
        let path = request.path_with_query.unwrap_or_default();

        let (trailers, writer) = future::new();
        writer.write(Ok(None)).unwrap();

        Ok(Response {
            status_code: 202,
            headers: Fields(vec![("x-path".to_string(), path.into_bytes())]),
            contents: None,
            trailers,
        })
    }
}

impl Random<Negative> for Host {
    fn get_random_bytes(&mut self, _: u64) -> Vec<u8> {
        unimplemented!()
    }

    fn get_random_u64(&mut self) -> u64 {
        unimplemented!()
    }
}

impl Insecure<Negative> for Host {
    fn get_insecure_random_bytes(&mut self, _: u64) -> Vec<u8> {
        unimplemented!()
    }

    fn get_insecure_random_u64(&mut self) -> u64 {
        unimplemented!()
    }
}

impl InsecureSeed<Negative> for Host {
    fn get_insecure_seed(&mut self) -> (u64, u64) {
        unimplemented!()
    }
}

#[allow(refining_impl_trait)]
impl ServiceImports<Negative> for Host {
    type WasiCliTypesV033 = Self;
    fn wasi_cli_types_v0_3_3(&mut self) -> &mut Self {
        self
    }

    type Stdout = Self;
    fn stdout(&mut self) -> &mut Self {
        self
    }

    type Stderr = Self;
    fn stderr(&mut self) -> &mut Self {
        self
    }

    type Stdin = Self;
    fn stdin(&mut self) -> &mut Self {
        self
    }

    type WasiClocksTypesV033 = Self;
    fn wasi_clocks_types_v0_3_3(&mut self) -> &mut Self {
        self
    }

    type WasiHttpTypesV033 = Self;
    fn wasi_http_types_v0_3_3(&mut self) -> &mut Self {
        self
    }

    type Client = Self;
    fn client(&mut self) -> &mut Self {
        self
    }

    type MonotonicClock = Self;
    fn monotonic_clock(&mut self) -> &mut Self {
        self
    }

    type SystemClock = Self;
    fn system_clock(&mut self) -> &mut Self {
        self
    }

    type Random = Self;
    fn random(&mut self) -> &mut Self {
        self
    }

    type Insecure = Self;
    fn insecure(&mut self) -> &mut Self {
        self
    }

    type InsecureSeed = Self;
    fn insecure_seed(&mut self) -> &mut Self {
        self
    }
}

/// A sandbox with the bindings of the `service` world and the imports of `host`, loaded with
/// `wasi_http_sample`.
fn service_sandbox(host: Host) -> bindings::ServiceSandbox<Host, LoadedWasmSandbox> {
    let mut proto = SandboxBuilder::new()
        .with_guest_scratch_size(100 * 1024 * 1024)
        .build()
        .unwrap();
    let rt = bindings::register_host_functions(&mut proto, host).unwrap();
    let module = get_wasm_module_path("wasi_http_sample.aot").unwrap();
    let sb = proto.load_runtime().unwrap().load_module(module).unwrap();

    bindings::ServiceSandbox::new(sb, rt)
}

/// The host reads the body and then the trailers, which the guest provides after `handle` returns.
#[test]
#[ignore = "needs a guest runtime built for the wasi:http service world"]
fn handler_answers_a_request() {
    let mut sb = service_sandbox(Host::default());

    // An empty body, ended by dropping its writer, and no trailers.
    let (contents, _) = stream::new();
    let (trailers, writer) = future::new();
    writer.write(Ok(None)).unwrap();

    let request = Request {
        path_with_query: Some("/smoke".to_string()),
        contents,
        trailers,
    };

    let (status_code, headers, body, trailers) = sb
        .block_on(|sh| async {
            let response = Handler::handle(sh, request).await?.unwrap();
            let mut contents = response.contents.unwrap();
            let mut body = Vec::new();

            while let Some(chunk) = contents.read_chunk().await? {
                body.extend_from_slice(&chunk);
            }

            let trailers = response.trailers.await?;
            anyhow::Ok((response.status_code, response.headers, body, trailers))
        })
        .unwrap();

    assert_eq!(status_code, 200);
    assert_eq!(
        headers,
        Fields(vec![("content-type".to_string(), b"text/plain".to_vec())])
    );
    assert_eq!(body, b"hello /smoke");
    assert_matches!(trailers, Ok(None));
}

/// The body and trailers cross to the guest and back. The host writes the trailers after `handle`
/// returns.
#[test]
#[ignore = "needs a guest runtime built for the wasi:http service world"]
fn handler_echoes_a_request() {
    let mut sb = service_sandbox(Host::default());
    let (contents, mut contents_writer) = stream::new();
    let (trailers, trailers_writer) = future::new();
    let request = Request {
        path_with_query: Some("/echo".to_string()),
        contents,
        trailers,
    };
    let trailer = ("x-trailer".to_string(), b"done".to_vec());

    let (headers, body, trailers) = sb
        .block_on(|sh| async {
            contents_writer.write_all(b"ping").await?;
            contents_writer.close();

            let response = Handler::handle(sh, request).await?.unwrap();
            trailers_writer.write(Ok(Some(Fields(vec![trailer.clone()]))))?;

            let mut contents = response.contents.unwrap();
            let mut body = Vec::new();

            while let Some(chunk) = contents.read_chunk().await? {
                body.extend_from_slice(&chunk);
            }

            let trailers = response.trailers.await?;
            anyhow::Ok((response.headers, body, trailers))
        })
        .unwrap();

    assert_eq!(headers, Fields(Vec::new()));
    assert_eq!(body, b"ping");
    assert_matches!(trailers, Ok(Some(Fields(fields))) if fields == [trailer]);
}

/// The handler awaits the host's `client.send`, which runs after `handle` returns, and answers
/// with its response.
#[test]
#[ignore = "needs a guest runtime built for the wasi:http service world"]
fn handler_sends_a_request() {
    let mut sb = service_sandbox(Host::default());
    let (contents, _) = stream::new();
    let (trailers, writer) = future::new();
    writer.write(Ok(None)).unwrap();

    let request = Request {
        path_with_query: Some("/send".to_string()),
        contents,
        trailers,
    };

    let (status_code, headers, has_contents, trailers) = sb
        .block_on(|sh| async {
            let response = Handler::handle(sh, request).await?.unwrap();
            let trailers = response.trailers.await?;
            anyhow::Ok((
                response.status_code,
                response.headers,
                response.contents.is_some(),
                trailers,
            ))
        })
        .unwrap();

    assert_eq!(status_code, 202);
    assert_eq!(
        headers,
        Fields(vec![("x-path".to_string(), b"/send".to_vec())])
    );
    assert!(!has_contents);
    assert_matches!(trailers, Ok(None));
}

/// The handler awaits the host's `wait-for`, which has no result, before it answers.
#[test]
#[ignore = "needs a guest runtime built for the wasi:http service world"]
fn handler_waits_before_answering() {
    let host = Host::default();
    let waits = host.waits.clone();
    let mut sb = service_sandbox(host);
    let (contents, _) = stream::new();
    let (trailers, writer) = future::new();
    writer.write(Ok(None)).unwrap();

    let request = Request {
        path_with_query: Some("/wait".to_string()),
        contents,
        trailers,
    };

    let body = sb
        .block_on(|sh| async {
            let response = Handler::handle(sh, request).await?.unwrap();
            let mut contents = response.contents.unwrap();
            let mut body = Vec::new();

            while let Some(chunk) = contents.read_chunk().await? {
                body.extend_from_slice(&chunk);
            }

            anyhow::Ok(body)
        })
        .unwrap();

    assert_eq!(*waits.lock().unwrap(), [1_000_000]);
    assert_eq!(body, b"hello /wait");
}

/// Two calls of the handler overlap. The host ends their `wait-for` calls only once both wait.
#[test]
#[ignore = "needs a guest runtime built for the wasi:http service world"]
fn handler_answers_two_requests_at_once() {
    let mut sb = service_sandbox(Host {
        overlap: Some(Arc::new(Barrier::new(2))),
        ..Host::default()
    });

    let request = || {
        let (contents, _) = stream::new();
        let (trailers, _) = future::new();

        Request {
            path_with_query: Some("/wait".to_string()),
            contents,
            trailers,
        }
    };

    let (first, second) = sb
        .block_on(|sh| async {
            tokio::try_join!(
                Handler::handle(sh.clone(), request()),
                Handler::handle(sh, request()),
            )
        })
        .unwrap();

    assert!(first.is_ok());
    assert!(second.is_ok());
}

/// The handler drops the request that it gets, which drops the host's request and closes its body.
#[test]
#[ignore = "needs a guest runtime built for the wasi:http service world"]
fn handler_drops_a_request() {
    let mut sb = service_sandbox(Host::default());
    let (contents, mut contents_writer) = stream::new();
    let (trailers, _) = future::new();
    let request = Request {
        path_with_query: Some("/smoke".to_string()),
        contents,
        trailers,
    };

    let written = sb
        .block_on(|sh| async {
            Handler::handle(sh, request).await?.unwrap();
            anyhow::Ok(contents_writer.write_all(b"ping").await)
        })
        .unwrap();

    assert_eq!(written, Err(StreamError::ReaderClosed));
}

/// The call of a handler that traps fails with the cause of the trap.
#[test]
#[ignore = "needs a guest runtime built for the wasi:http service world"]
fn handler_traps() {
    let mut sb = service_sandbox(Host::default());
    let (contents, _) = stream::new();
    let (trailers, _) = future::new();
    let request = Request {
        path_with_query: Some("/trap".to_string()),
        contents,
        trailers,
    };

    let error = sb
        .block_on(|sh| Handler::handle(sh, request))
        .err()
        .unwrap();

    assert!(
        error
            .to_string()
            .contains("wasm trap: wasm `unreachable` instruction executed"),
        "{error}"
    );
}
