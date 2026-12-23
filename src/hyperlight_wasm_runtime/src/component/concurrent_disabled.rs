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

//! Runs component code on the stack of the guest call, in builds without
//! `component_model_async`.
//!
//! [`super::concurrent`] has the same functions for builds with the feature, and `call_async` for
//! async exports.

use hyperlight_guest::error::Result;
use wasmtime::component::{
    Component, ComponentNamedList, Instance, Lift, Linker, Lower, TypedFunc,
};
use wasmtime::Store;

use crate::map_wasmtime_error;

/// Instantiate `component` in `store`, with the imports that `linker` defines.
pub(crate) fn instantiate(
    linker: &Linker<()>,
    store: &mut Store<()>,
    component: &Component,
) -> Result<Instance> {
    linker
        .instantiate(store, component)
        .map_err(map_wasmtime_error)
}

/// Call `func` in `store` with `params`, and return its results.
///
/// Only Wasmtime 36 LTS needs an explicit `post_return` after the call. Wasmtime 45 calls
/// post-return from `TypedFunc::call` and makes `post_return` a no-op
/// (<https://github.com/bytecodealliance/wasmtime/pull/12498>).
pub(crate) fn call<Params, Return>(
    func: &TypedFunc<Params, Return>,
    store: &mut Store<()>,
    params: Params,
) -> Result<Return>
where
    Params: ComponentNamedList + Lower,
    Return: ComponentNamedList + Lift,
{
    let ret = func.call(&mut *store, params).map_err(map_wasmtime_error)?;

    #[cfg(feature = "wasmtime_lts")]
    func.post_return(&mut *store).map_err(map_wasmtime_error)?;

    Ok(ret)
}
