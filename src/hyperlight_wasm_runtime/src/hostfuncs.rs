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

use alloc::format;
use alloc::string::ToString;
use alloc::vec::Vec;

use hyperlight_common::flatbuffer_wrappers::function_types::{ValueType, Values};
use hyperlight_common::flatbuffer_wrappers::guest_error::ErrorCode;
use hyperlight_guest::error::{HyperlightGuestError, Result};
use hyperlight_guest_bin::host_comm::call_host_function;
use wasmtime::{Caller, Engine, FuncType, Val, ValType};

use crate::marshal;

pub(crate) type HostFunctionDefinition =
    hyperlight_common::flatbuffer_wrappers::host_function_definition::HostFunctionDefinition;
pub(crate) type HostFunctionDetails =
    hyperlight_common::flatbuffer_wrappers::host_function_details::HostFunctionDetails;

pub(crate) fn hostfunc_type(d: &HostFunctionDefinition, e: &Engine) -> Result<FuncType> {
    let mut params = Vec::new();
    let mut last_was_vec = false;

    for p in d.parameter_types.iter() {
        if last_was_vec && *p != ValueType::Int {
            return Err(HyperlightGuestError::new(
                ErrorCode::GuestError,
                "Host function vector parameter missing length".to_string(),
            ));
        }

        params.push(match p {
            ValueType::Int | ValueType::UInt => ValType::I32,
            ValueType::Long | ValueType::ULong => ValType::I64,
            ValueType::Bool => ValType::I32,
            ValueType::Float => ValType::F32,
            ValueType::Double => ValType::F64,
            ValueType::String => ValType::I32,
            ValueType::VecBytes => {
                last_was_vec = true;
                ValType::I32
            }
            ValueType::ByteChunks => {
                last_was_vec = true;
                ValType::I32
            }
            ValueType::StreamReader | ValueType::StreamReaders => {
                return Err(unsupported_type(d, *p));
            }
        });
    }
    let mut results = Vec::new();

    match d.return_types.as_ref() {
        [] => {}
        [ValueType::Int | ValueType::UInt] => results.push(ValType::I32),
        [ValueType::Long | ValueType::ULong] => results.push(ValType::I64),
        [ValueType::Bool] => results.push(ValType::I32),
        [ValueType::Float] => results.push(ValType::F32),
        [ValueType::Double] => results.push(ValType::F64),
        [ValueType::String] => results.push(ValType::I32),
        // TODO: this comment about using i64 for VecBytes doesn't seem to match with what
        //       hl_return_to_val was doing, check if this is still correct.
        /* For compatibility with old host, we return
         * a packed i64 with a (wasm32) pointer in the lower half and
         * a length in the upper half. */
        [ValueType::VecBytes] => results.push(ValType::I64),
        [ValueType::ByteChunks] => results.push(ValType::I64),
        [rt @ (ValueType::StreamReader | ValueType::StreamReaders)] => {
            return Err(unsupported_type(d, *rt));
        }
        _ => {
            return Err(HyperlightGuestError::new(
                ErrorCode::GuestError,
                format!(
                    "Host function {} returns more than one value",
                    d.function_name
                ),
            ));
        }
    }
    Ok(FuncType::new(e, params, results))
}

/// The error for a host function value type that Wasm modules can't pass.
fn unsupported_type(d: &HostFunctionDefinition, t: ValueType) -> HyperlightGuestError {
    HyperlightGuestError::new(
        ErrorCode::GuestError,
        format!(
            "Host function {} uses {t:?}, which Wasm modules don't support",
            d.function_name
        ),
    )
}

pub(crate) fn call<T>(
    d: &HostFunctionDefinition,
    mut c: Caller<'_, T>,
    ps: &[Val],
    rs: &mut [Val],
) -> Result<()> {
    let params: Values = d
        .parameter_types
        .iter()
        .scan((ps.iter(), None), |s, t| {
            marshal::val_to_hl_param(&mut c, |c, n| c.get_export(n), s, t)
        })
        .collect();

    let rv = call_host_function(&d.function_name, params, &d.return_types)
        .expect("Host function call failed");

    assert!(
        rv.iter()
            .map(ValueType::from)
            .eq(d.return_types.iter().copied()),
        "Host function return type mismatch"
    );

    // `hostfunc_type` gives the function at most one result.
    if let Some(rv) = rv.into_iter().next() {
        rs[0] = marshal::hl_return_to_val(&mut c, |c, n| c.get_export(n), rv)?;
    }

    Ok(())
}
