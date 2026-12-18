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
use alloc::{format, vec};
use core::ops::{Deref, DerefMut};

use hyperlight_common::flatbuffer_wrappers::function_call::FunctionCall;
use hyperlight_common::flatbuffer_wrappers::function_types::{Value, ValueType, Values};
use hyperlight_common::flatbuffer_wrappers::guest_error::ErrorCode;
use hyperlight_common::func::ValueTuple;
use hyperlight_guest::error::{HyperlightGuestError, Result};
use hyperlight_guest_bin::guest_function::definition::GuestFunctionDefinition;
use hyperlight_guest_bin::guest_function::register::register_function;
use hyperlight_guest_bin::host_comm::print_output_with_host_print;
use spin::Mutex;
use tracing::instrument;
use wasmtime::{Config, Engine, Linker, Module, Store, Val};

use crate::{hostfuncs, map_wasmtime_error, marshal, platform, wasip1};

// Set by transition to WasmSandbox (by init_wasm_runtime)
static CUR_ENGINE: Mutex<Option<Engine>> = Mutex::new(None);
static CUR_LINKER: Mutex<Option<Linker<()>>> = Mutex::new(None);
// Set by transition to LoadedWasmSandbox (by load_wasm_module/load_wasm_module_phys)
static CUR_MODULE: Mutex<Option<Module>> = Mutex::new(None);
static CUR_STORE: Mutex<Option<Store<()>>> = Mutex::new(None);
static CUR_INSTANCE: Mutex<Option<wasmtime::Instance>> = Mutex::new(None);

#[no_mangle]
#[instrument(skip_all, level = "Info")]
pub fn guest_dispatch_function(function_call: FunctionCall) -> Result<Values> {
    let mut store = CUR_STORE.lock();
    let store = store.deref_mut().as_mut().ok_or(HyperlightGuestError::new(
        ErrorCode::GuestError,
        "No wasm store available".to_string(),
    ))?;
    let instance = CUR_INSTANCE.lock();
    let instance = instance.deref().as_ref().ok_or(HyperlightGuestError::new(
        ErrorCode::GuestError,
        "No wasm instance available".to_string(),
    ))?;

    // Free any return value allocations from the previous VM call
    // This implements the memory model where hyperlight owns return values
    // and frees them on the next VM entry
    marshal::free_return_value_allocations(&mut *store, &|ctx, name| {
        instance.get_export(ctx, name)
    })?;

    let func = instance
        .get_func(&mut *store, &function_call.function_name)
        .ok_or(HyperlightGuestError::new(
            ErrorCode::GuestError,
            "Function not found".to_string(),
        ))?;

    let mut w_params = vec![];

    for f_param in function_call.parameters.iter() {
        w_params.push(marshal::hl_param_to_val(
            &mut *store,
            |ctx, name| instance.get_export(ctx, name),
            f_param,
        )?);
    }

    let return_type = match function_call.return_types.as_slice() {
        [] => None,
        [return_type] => Some(*return_type),
        return_types => {
            return Err(HyperlightGuestError::new(
                ErrorCode::GuestError,
                format!("Wasm functions return at most one value, not {return_types:?}"),
            ))
        }
    };

    let mut results = vec![Val::I32(0); usize::from(return_type.is_some())];
    func.call(&mut *store, &w_params, &mut results)
        .map_err(map_wasmtime_error)?;
    marshal::val_to_hl_result(
        &mut *store,
        |ctx, name| instance.get_export(ctx, name),
        return_type,
        &results,
    )
}

#[instrument(skip_all, level = "Info")]
fn init_wasm_runtime(function_call: FunctionCall) -> Result<Values> {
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
    config.target("pulley64").map_err(|_| {
        HyperlightGuestError::new(
            ErrorCode::GuestError,
            "Failed to set wasmtime target: pulley64".to_string(),
        )
    })?;

    // Core modules can't use component-model async. Precompiled modules record this setting,
    // so keeping it off lets them load whether or not the runtime has component_model_async.
    #[cfg(feature = "component_model_async")]
    config.concurrency_support(false);

    let engine = Engine::new(&config).map_err(map_wasmtime_error)?;
    let mut linker = Linker::new(&engine);
    wasip1::register_handlers(&mut linker)?;

    // Parse host function details pushed by the host as a parameter
    let bytes = match function_call.parameters.first() {
        Some(Value::VecBytes(ref b)) => b,
        Some(_) => {
            return Err(HyperlightGuestError::new(
                ErrorCode::GuestFunctionParameterTypeMismatch,
                "InitWasmRuntime: first parameter must be VecBytes".to_string(),
            ))
        }
        None => {
            return Err(HyperlightGuestError::new(
                ErrorCode::GuestFunctionParameterTypeMismatch,
                "InitWasmRuntime: expected 1 parameter, got 0".to_string(),
            ))
        }
    };

    let hfd: hostfuncs::HostFunctionDetails = postcard::from_bytes(bytes).map_err(|e| {
        HyperlightGuestError::new(
            ErrorCode::GuestError,
            alloc::format!("Failed to parse host function details: {:?}", e),
        )
    })?;
    let hostfuncs = hfd.host_functions.unwrap_or_default();

    for hostfunc in hostfuncs.iter() {
        let captured = hostfunc.clone();
        linker
            .func_new(
                "env",
                &hostfunc.function_name,
                hostfuncs::hostfunc_type(hostfunc, &engine)?,
                move |c, ps, rs| {
                    hostfuncs::call(&captured, c, ps, rs)
                        .map_err(|e| wasmtime::Error::msg(format!("{:?}", e)))
                },
            )
            .map_err(map_wasmtime_error)?;
    }

    *CUR_ENGINE.lock() = Some(engine);
    *CUR_LINKER.lock() = Some(linker);
    Ok(0i32.into_value())
}

#[instrument(skip_all, level = "Info")]
fn load_wasm_module(function_call: FunctionCall) -> Result<Values> {
    if let (Value::VecBytes(ref wasm_bytes), Value::Int(ref _len), Some(ref engine)) = (
        &function_call.parameters[0],
        &function_call.parameters[1],
        &*CUR_ENGINE.lock(),
    ) {
        let linker = CUR_LINKER.lock();
        let linker = linker.deref().as_ref().ok_or(HyperlightGuestError::new(
            ErrorCode::GuestError,
            "impossible: wasm runtime has no valid linker".to_string(),
        ))?;

        let module =
            unsafe { Module::deserialize(engine, wasm_bytes).map_err(map_wasmtime_error)? };
        let mut store = Store::new(engine, ());
        let instance = linker
            .instantiate(&mut store, &module)
            .map_err(map_wasmtime_error)?;

        *CUR_MODULE.lock() = Some(module);
        *CUR_STORE.lock() = Some(store);
        *CUR_INSTANCE.lock() = Some(instance);
        Ok(0i32.into_value())
    } else {
        Err(HyperlightGuestError::new(
            ErrorCode::GuestFunctionParameterTypeMismatch,
            "Invalid parameters passed to LoadWasmModule".to_string(),
        ))
    }
}

#[instrument(skip_all, level = "Info")]
fn load_wasm_module_phys(function_call: FunctionCall) -> Result<Values> {
    if let (Value::ULong(ref phys), Value::ULong(ref len), Some(ref engine)) = (
        &function_call.parameters[0],
        &function_call.parameters[1],
        &*CUR_ENGINE.lock(),
    ) {
        let linker = CUR_LINKER.lock();
        let linker = linker.deref().as_ref().ok_or(HyperlightGuestError::new(
            ErrorCode::GuestError,
            "impossible: wasm runtime has no valid linker".to_string(),
        ))?;

        let module = unsafe {
            Module::deserialize_raw(engine, platform::map_buffer(*phys, *len))
                .map_err(map_wasmtime_error)?
        };
        let mut store = Store::new(engine, ());
        let instance = linker
            .instantiate(&mut store, &module)
            .map_err(map_wasmtime_error)?;

        *CUR_MODULE.lock() = Some(module);
        *CUR_STORE.lock() = Some(store);
        *CUR_INSTANCE.lock() = Some(instance);
        Ok(().into_value())
    } else {
        Err(HyperlightGuestError::new(
            ErrorCode::GuestFunctionParameterTypeMismatch,
            "Invalid parameters passed to LoadWasmModulePhys".to_string(),
        ))
    }
}

// GuestFunctionDefinition expects a function pointer
#[no_mangle]
#[instrument(skip_all, level = "Info")]
pub extern "C" fn hyperlight_main() {
    register_function(GuestFunctionDefinition::new(
        "PrintOutput".to_string(),
        vec![ValueType::String],
        vec![ValueType::Int],
        print_output_with_host_print,
    ));

    register_function(GuestFunctionDefinition::new(
        "InitWasmRuntime".to_string(),
        vec![ValueType::VecBytes],
        vec![ValueType::Int],
        init_wasm_runtime,
    ));

    register_function(GuestFunctionDefinition::new(
        "LoadWasmModule".to_string(),
        vec![ValueType::VecBytes, ValueType::Int],
        vec![ValueType::Int],
        load_wasm_module,
    ));
    register_function(GuestFunctionDefinition::new(
        "LoadWasmModulePhys".to_string(),
        vec![ValueType::ULong, ValueType::ULong],
        vec![],
        load_wasm_module_phys,
    ));
}
