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

//! A component of the wasi:http `service` world. Its handler echoes requests to `/echo`, forwards
//! requests to `/send` through `client.send`, traps on `/trap`, and greets other paths, after
//! waiting for a millisecond on `/wait`.

#[allow(warnings)]
#[rustfmt::skip]
mod bindings {
    wit_bindgen::generate!({
        path: "wit/wasi-http.wit",
        world: "service",
        generate_all,
    });
}

use bindings::exports::wasi::http::handler::Guest;
use bindings::wasi::clocks::monotonic_clock;
use bindings::wasi::http::client;
use bindings::wasi::http::types::{ErrorCode, Fields, Request, Response};
use bindings::{wit_future, wit_stream};

/// The component, which has no state.
struct Component;

impl Guest for Component {
    /// Echo a request to `/echo`, answer a request to `/send` with the response that `client.send`
    /// gets for it, and trap on `/trap`. Answer any other request with a `text/plain` body that
    /// greets its path, after waiting for a millisecond on `/wait`.
    async fn handle(request: Request) -> Result<Response, ErrorCode> {
        let path = request.get_path_with_query().unwrap_or_default();

        if path == "/echo" {
            return Ok(echo(request));
        }

        if path == "/send" {
            return client::send(request).await;
        }

        if path == "/trap" {
            core::arch::wasm32::unreachable();
        }

        if path == "/wait" {
            monotonic_clock::wait_for(1_000_000).await;
        }

        let content_type = ("content-type".to_string(), b"text/plain".to_vec());
        let headers =
            Fields::from_list(&[content_type]).map_err(|_| ErrorCode::InternalError(None))?;

        // The writes finish after `handle` returns, when the host reads them.
        let (mut contents_writer, contents) = wit_stream::new();
        let body = format!("hello {path}").into_bytes();
        wit_bindgen::spawn_local(async move {
            contents_writer.write_all(body).await;
        });

        let (trailers_writer, trailers) = wit_future::new(|| Ok(None));
        wit_bindgen::spawn_local(async move {
            let _ = trailers_writer.write(Ok(None)).await;
        });

        let (response, _transmitted) = Response::new(headers, Some(contents), trailers);
        Ok(response)
    }
}

/// Answer with the body and trailers of `request`.
fn echo(request: Request) -> Response {
    // `res` reports errors in handling the request. Echoing has none.
    let (res_writer, res) = wit_future::new(|| Ok(()));
    wit_bindgen::spawn_local(async move {
        let _ = res_writer.write(Ok(())).await;
    });

    let (contents, trailers) = Request::consume_body(request, res);
    let (response, _transmitted) = Response::new(Fields::new(), Some(contents), trailers);
    response
}

bindings::export!(Component with_types_in bindings);
