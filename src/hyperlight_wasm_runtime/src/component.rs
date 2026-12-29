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

use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;
use core::result::Result::*;

use hyperlight_common::flatbuffer_wrappers::function_call::FunctionCall;
use hyperlight_common::flatbuffer_wrappers::function_types::{
    ParameterType, ParameterValue, ReturnType, ReturnValue,
};
use hyperlight_common::flatbuffer_wrappers::guest_error::ErrorCode;
use hyperlight_guest::error::{HyperlightGuestError, Result};
use hyperlight_guest_bin::guest_function::definition::GuestFunctionDefinition;
use hyperlight_guest_bin::guest_function::register::register_function;
use hyperlight_guest_bin::host_comm::call_host_function;
use spin::Mutex;
use tracing::instrument;
use wasmtime::component::{Component, Instance, Linker};
use wasmtime::{Config, Engine, Store};

use crate::{map_wasmtime_error, platform};

static CUR_ENGINE: Mutex<Option<Engine>> = Mutex::new(None);
static CUR_LINKER: Mutex<Option<Linker<()>>> = Mutex::new(None);
static CUR_STORE: Mutex<Option<Store<()>>> = Mutex::new(None);
static CUR_INSTANCE: Mutex<Option<Instance>> = Mutex::new(None);

// Wasmtime may wrap a failed import in a Wasm backtrace. Keep the
// original Hyperlight code and message available for the host.
#[derive(Debug)]
pub(crate) struct HostCallError(pub(crate) HyperlightGuestError);

impl core::fmt::Display for HostCallError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0.message)
    }
}

impl core::error::Error for HostCallError {}

hyperlight_wasm_macro::wasm_guest_bindgen!();

// dummy for compatibility with the module loading approach
#[instrument(skip_all, level = "Info")]
fn init_wasm_runtime(_function_call: FunctionCall) -> Result<ReturnValue> {
    Ok(ReturnValue::Int(0))
}

#[instrument(skip_all, level = "Info")]
fn load_component_common(engine: &Engine, component: Component) -> Result<()> {
    let mut store = Store::new(engine, ());
    let instance = (*CUR_LINKER.lock())
        .as_ref()
        .unwrap()
        .instantiate(&mut store, &component)
        .map_err(map_wasmtime_error)?;
    *CUR_STORE.lock() = Some(store);
    *CUR_INSTANCE.lock() = Some(instance);
    Ok(())
}

#[instrument(skip_all, level = "Info")]
fn load_wasm_module(function_call: FunctionCall) -> Result<ReturnValue> {
    if let (
        ParameterValue::VecBytes(ref wasm_bytes),
        ParameterValue::Int(ref _len),
        Some(ref engine),
    ) = (
        &function_call.parameters.as_ref().unwrap()[0],
        &function_call.parameters.as_ref().unwrap()[1],
        &*CUR_ENGINE.lock(),
    ) {
        let component =
            unsafe { Component::deserialize(engine, wasm_bytes).map_err(map_wasmtime_error)? };
        load_component_common(engine, component)?;
        Ok(ReturnValue::Int(0))
    } else {
        Err(HyperlightGuestError::new(
            ErrorCode::GuestFunctionParameterTypeMismatch,
            "Invalid parameters passed to LoadWasmModule".to_string(),
        ))
    }
}

#[instrument(skip_all, level = "Info")]
fn load_wasm_module_phys(function_call: FunctionCall) -> Result<ReturnValue> {
    if let (ParameterValue::ULong(ref phys), ParameterValue::ULong(ref len), Some(ref engine)) = (
        &function_call.parameters.as_ref().unwrap()[0],
        &function_call.parameters.as_ref().unwrap()[1],
        &*CUR_ENGINE.lock(),
    ) {
        let component = unsafe {
            Component::deserialize_raw(engine, platform::map_buffer(*phys, *len))
                .map_err(map_wasmtime_error)?
        };
        load_component_common(engine, component)?;
        Ok(ReturnValue::Void(()))
    } else {
        Err(HyperlightGuestError::new(
            ErrorCode::GuestFunctionParameterTypeMismatch,
            "Invalid parameters passed to LoadWasmModulePhys".to_string(),
        ))
    }
}

#[no_mangle]
#[instrument(skip_all, level = "Info")]
pub extern "C" fn hyperlight_main() {
    let mut config = Config::new();
    // Enable x86_float_abi_ok only for the latest Wasmtime native x86 target.
    // Safety:
    // We are using hyperlight cargo to build the guest which
    // sets the Rust target to be compiled with the hard-float ABI manually via
    // `-Zbuild-std` and a custom target JSON configuration
    // See https://github.com/bytecodealliance/wasmtime/pull/11553
    #[cfg(all(not(feature = "wasmtime_lts"), not(pulley)))]
    unsafe {
        config.x86_float_abi_ok(true)
    };
    config.with_custom_code_memory(Some(alloc::sync::Arc::new(platform::WasmtimeCodeMemory {})));
    #[cfg(gdb)]
    config.debug_info(true);
    #[cfg(pulley)]
    config
        .target("pulley64")
        .map_err(|_| {
            HyperlightGuestError::new(
                ErrorCode::GuestError,
                "Failed to set wasmtime target: pulley64".to_string(),
            )
        })
        .unwrap();
    let engine = Engine::new(&config).unwrap();
    let linker = Linker::new(&engine);
    *CUR_ENGINE.lock() = Some(engine);
    *CUR_LINKER.lock() = Some(linker);

    hyperlight_guest_wasm_init();

    register_function(GuestFunctionDefinition::new(
        "InitWasmRuntime".to_string(),
        vec![ParameterType::VecBytes],
        ReturnType::Int,
        init_wasm_runtime,
    ));
    register_function(GuestFunctionDefinition::new(
        "LoadWasmModule".to_string(),
        vec![ParameterType::VecBytes, ParameterType::Int],
        ReturnType::Int,
        load_wasm_module,
    ));
    register_function(GuestFunctionDefinition::new(
        "LoadWasmModulePhys".to_string(),
        vec![ParameterType::ULong, ParameterType::ULong],
        ReturnType::Void,
        load_wasm_module_phys,
    ));
}

#[no_mangle]
#[instrument(skip_all, level = "Info")]
pub fn guest_dispatch_function(function_call: FunctionCall) -> Result<ReturnValue> {
    Err(HyperlightGuestError::new(
        ErrorCode::GuestFunctionNotFound,
        function_call.function_name.clone(),
    ))
}
