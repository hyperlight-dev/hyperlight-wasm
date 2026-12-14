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

// general todos:
// - split out the general guest codegen (to do an `impl Imports for
//   Host {}`) vs the wasmtime-specific codegen
// - once that is done it will be easy to support resources exported
//    from the guest properly. (the current issue is that since the
//    host-interaction code is fused with the wasmtime-interface code,
//    it is impossible to come up with an <I: Imports> to instantiate
//    the `Resources` struct with.)

use hyperlight_component_util::emit::{
    FnName, ResolvedBoundVar, State, WitName, kebab_to_fn, kebab_to_namespace, kebab_to_type,
    kebab_to_var, split_wit_name,
};
use hyperlight_component_util::etypes::{
    Component, Defined, ExternDecl, ExternDesc, Func, Handleable, Instance, TypeBound, Tyvar,
};
use hyperlight_component_util::hl::{
    emit_fn_hl_name, emit_hl_marshal_lowered_result, emit_hl_marshal_param,
    emit_hl_marshal_readers, emit_hl_unmarshal_lowered_result, emit_hl_unmarshal_param,
    emit_hl_unmarshal_readers, has_stream, lowered_result,
};
use hyperlight_component_util::{resource, rtypes};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};

/// Whether a parameter of `ft` holds a stream or a future, whose readers a
/// call passes in a list after the parameters.
fn params_have_stream(ft: &Func) -> bool {
    ft.params.iter().any(|p| has_stream(&p.ty))
}

/// Whether the result of a call of `ft` holds a stream or a future, whose
/// readers the call returns in a list next to the result. An async call
/// returns a future of the result.
fn result_has_stream(ft: &Func) -> bool {
    lowered_result(ft).as_ref().is_some_and(has_stream)
}

/// Whether `ed` is a function that is async or passes a stream or a future,
/// or an instance with one.
fn extern_needs_component_model_async(ed: &ExternDecl) -> bool {
    match &ed.desc {
        ExternDesc::Func(ft) => ft.async_ || params_have_stream(ft) || result_has_stream(ft),
        ExternDesc::Instance(it) => it.exports.iter().any(extern_needs_component_model_async),
        ExternDesc::CoreModule(_) | ExternDesc::Type(_) | ExternDesc::Component(_) => false,
    }
}

/// Whether the glue for `ct` needs the runtime's `component_model_async`
/// feature, which provides the stream bridge and concurrent host functions.
///
/// The glue names the bridge's readers in each type that holds a stream or
/// a future: in the types that the world defines, which include those of
/// its instances, and in the types that its functions pass. Async functions
/// need Wasmtime's component model async support, and async imports need
/// concurrent host functions.
fn needs_component_model_async(ct: &Component) -> bool {
    let defines_stream = ct
        .uvars
        .iter()
        .chain(&ct.instance.evars)
        .any(|tv| matches!(&tv.bound, TypeBound::Eq(Defined::Value(vt)) if has_stream(vt)));

    defines_stream
        || ct
            .imports
            .iter()
            .chain(&ct.instance.unqualified.exports)
            .any(extern_needs_component_model_async)
}

// Emit code to register this particular extern definition with the
// wasmtime linker, calling through Hyperlight.
//
// depth: how many instances deep (from the root component) this is,
// used to keep track of which linker instance to register on
fn emit_import_extern_decl<'b>(
    s: &mut State<'_, 'b>,
    depth: u32,
    ed: &ExternDecl<'b>,
) -> TokenStream {
    match &ed.desc {
        ExternDesc::CoreModule(_) => panic!("core module (im/ex)ports are not supported"),
        ExternDesc::Func(ft) => {
            let fname = emit_fn_hl_name(s, ed.kebab_name);
            let li = format_ident!("li{}", depth);
            let edkn = ed.kebab_name;
            let pts = ft
                .params
                .iter()
                .map(|p| rtypes::emit_value(s, &p.ty))
                .collect::<Vec<_>>();
            let (pds, mut pus) = ft.params.iter()
                .map(|p| {
                    let id = kebab_to_var(p.name.name);
                    let pd = quote! { #id };
                    let pu = emit_hl_marshal_param(s, id, &p.ty);
                    (pd, quote! { ::hyperlight_common::flatbuffer_wrappers::function_types::Value::VecBytes(#pu) })
                })
                .unzip::<_, _, Vec<_>, Vec<_>>();

            // The readers of the streams and futures in the arguments go to
            // the host in a list after them.
            let marshal_readers = if params_have_stream(ft) {
                pus.push(quote! { ::hyperlight_common::flatbuffer_wrappers::function_types::Value::StreamReaders(__hl_readers) });
                emit_hl_marshal_readers()
            } else {
                TokenStream::new()
            };

            let ret = format_ident!("ret");

            // The readers of the streams and futures in the result come back
            // in a list next to it.
            let (ret_type, unmarshal_readers) = if result_has_stream(ft) {
                let unmarshal_readers = emit_hl_unmarshal_readers();

                (
                    quote! { (::alloc::vec::Vec<u8>, ::alloc::vec::Vec<::hyperlight_common::stream::StreamReader<u8>>) },
                    quote! {
                        let (#ret, __hl_readers) = #ret;
                        #unmarshal_readers
                    },
                )
            } else {
                (quote! { ::alloc::vec::Vec<u8> }, TokenStream::new())
            };

            // The bridge converts streams and futures in the store of the call.
            // The result future of an async function is a Hyperlight future.
            let cx = if params_have_stream(ft) || (!ft.async_ && result_has_stream(ft)) {
                quote! { mut __hl_bridge_cx }
            } else {
                quote! { _ }
            };

            let is_ret_empty = ft.result.is_none();
            let ur = emit_hl_unmarshal_lowered_result(s, ret.clone(), ft);
            let rt = if is_ret_empty {
                quote! { () }
            } else {
                let rt = rtypes::emit_func_result(s, &ft.result);
                quote! { (#rt,) }
            };
            let call = quote! {
                #marshal_readers
                let #ret = ::hyperlight_guest_bin::host_comm::call_host_function(
                    #fname,
                    ::hyperlight_common::flatbuffer_wrappers::function_types::Values::from_vec(::alloc::vec![#(#pus,)*]),
                    <#ret_type as ::hyperlight_common::func::ValueTuple>::TYPES,
                )
                .and_then(|values| ::core::result::Result::Ok(<#ret_type as ::hyperlight_common::func::ValueTuple>::from_value(values)?))
                .unwrap();
                #unmarshal_readers
            };

            if ft.async_ {
                // The host returns a Hyperlight future of the result at once, and
                // the import awaits it outside the store. A failed future traps.
                // Wasmtime has `func_wrap_concurrent` only with component-model
                // async, so without the feature the statement is compiled out,
                // and the `compile_error!` stays the only error.
                let (pat, val) = if is_ret_empty {
                    (quote! { () }, quote! { () })
                } else {
                    (quote! { #ret }, quote! { (#ret,) })
                };

                quote! {
                    #[cfg(feature = "component_model_async")]
                    #li.func_wrap_concurrent::<(#(#pts,)*), #rt, _>(#edkn, |__hl_accessor, (#(#pds,)*)| {
                        let #ret = __hl_accessor.with(|#cx| {
                            #call
                            #ur
                        });

                        ::alloc::boxed::Box::pin(async move {
                            let #pat = #ret.await.map_err(|e| ::wasmtime::format_err!("async import {} failed: {}", #fname, e))?;
                            ::core::result::Result::Ok(#val)
                        })
                    }).unwrap();
                }
            } else {
                let ur = if is_ret_empty {
                    quote! { () }
                } else {
                    quote! { ({ #ur },) }
                };

                quote! {
                    #li.func_wrap::<_, (#(#pts,)*), #rt>(#edkn, |#cx, (#(#pds,)*)| {
                        #call
                        ::core::result::Result::Ok(#ur)
                    }).unwrap();
                }
            }
        }
        ExternDesc::Type(t) => match t {
            Defined::Handleable(Handleable::Var(Tyvar::Bound(b))) => {
                let ResolvedBoundVar::Resource { rtidx } = s.resolve_bound_var(*b) else {
                    return quote! {};
                };
                let li = format_ident!("li{}", depth);
                let edkn = ed.kebab_name;
                let rtid = format_ident!("HostResource{rtidx}");
                quote! {
                    #li.resource(#edkn, ::wasmtime::component::ResourceType::host::<#rtid>(), |_, _| { Ok(()) }).unwrap();
                }
            }
            _ => quote! {},
        },
        ExternDesc::Instance(it) => {
            let edkn = ed.kebab_name;
            let wn = split_wit_name(ed.kebab_name);
            let li = format_ident!("li{}", depth);
            let depth = depth + 1;
            let lin = format_ident!("li{}", depth);
            let mut ret = quote! {
                let mut #lin = #li.instance(#edkn).unwrap();
            };
            ret.extend(emit_import_instance(s, wn.clone(), depth, it));
            ret
        }
        ExternDesc::Component(_) => {
            panic!("nested components not yet supported in rust bindings");
        }
    }
}

// Emit code to register this particular extern definition with
// Hyperlight as a callable function.
//
// path: the instance path (from the root component) where this
// definition may be found, used to locate the wasmtime function to
// call.
fn emit_export_extern_decl<'b>(
    s: &mut State<'_, 'b>,
    path: Vec<String>,
    ed: &ExternDecl<'b>,
) -> TokenStream {
    match &ed.desc {
        ExternDesc::CoreModule(_) => panic!("core module (im/ex)ports are not supported"),
        ExternDesc::Func(ft) => {
            let fname = emit_fn_hl_name(s, ed.kebab_name);
            let n = match kebab_to_fn(ed.kebab_name) {
                FnName::Plain(n) => n,
                FnName::Associated(_, _) => {
                    panic!("resources exported from wasm not yet supported")
                }
            };
            let nlit = ed.kebab_name;
            let mut pts = ft.params.iter().map(|_| quote! { ::hyperlight_common::flatbuffer_wrappers::function_types::ValueType::VecBytes }).collect::<Vec<_>>();
            let pwts = ft
                .params
                .iter()
                .map(|p| rtypes::emit_value(s, &p.ty))
                .collect::<Vec<_>>();
            let (pds, pus) = ft.params.iter().enumerate()
                .map(|(i, p)| {
                    let id = kebab_to_var(p.name.name);
                    let pd = quote! { let ::hyperlight_common::flatbuffer_wrappers::function_types::Value::VecBytes(#id) = &fc.parameters[#i] else { panic!("invariant violation: host passed non-VecBytes core hyperlight argument"); }; };
                    let pu = emit_hl_unmarshal_param(s, id, &p.ty);
                    (pd, pu)
                })
                .unzip::<_, _, Vec<_>, Vec<_>>();

            // The readers of the streams and futures in the arguments come
            // from the host in a list after them, and the bridge converts
            // them in the store of the call.
            let (fc, unmarshal_readers, params) = if params_have_stream(ft) {
                let unmarshal_readers = emit_hl_unmarshal_readers();
                pts.push(quote! { ::hyperlight_common::flatbuffer_wrappers::function_types::ValueType::StreamReaders });

                (
                    quote! { mut fc },
                    quote! {
                        let ::core::option::Option::Some(::hyperlight_common::flatbuffer_wrappers::function_types::Value::StreamReaders(__hl_readers)) = fc.parameters.pop() else {
                            panic!("invariant violation: host passed no StreamReaders core hyperlight argument");
                        };
                        #unmarshal_readers
                    },
                    quote! {
                        {
                            let mut __hl_bridge_cx = &mut *store;
                            (#(#pus,)*)
                        }
                    },
                )
            } else {
                (quote! { fc }, TokenStream::new(), quote! { (#(#pus,)*) })
            };

            // A component built for another world may lack the export, and
            // the call then fails without entering the component.
            let missing_export = format!("the loaded component does not export {fname}");
            let missing_export = quote! {
                ::hyperlight_guest::error::HyperlightGuestError::new(
                    ::hyperlight_common::flatbuffer_wrappers::guest_error::ErrorCode::GuestFunctionNotFound,
                    ::alloc::string::String::from(#missing_export),
                )
            };

            let get_instance = path.iter().map(|export| quote! {
                let instance_idx = Some(instance.get_export_index(&mut *store, instance_idx.as_ref(), #export).ok_or_else(|| #missing_export)?);
            }).collect::<Vec<_>>();
            let (function_call, ret) = emit_wasm_function_call(s, ft, pwts, params);
            let marshal_result = emit_hl_marshal_lowered_result(s, ret.clone(), ft);

            // The readers of the streams and futures in the result go to the
            // host in a list next to it. The bridge converts them in the store
            // of a sync call, and an async call returns a Hyperlight future.
            let (ret_value, ret_types) = if result_has_stream(ft) {
                let marshal_readers = emit_hl_marshal_readers();
                let cx = (!ft.async_).then(|| quote! { let mut __hl_bridge_cx = &mut *store; });

                (
                    quote! {
                        {
                            #cx
                            #marshal_readers
                            <(::alloc::vec::Vec<u8>, ::alloc::vec::Vec<::hyperlight_common::stream::StreamReader<u8>>) as ::hyperlight_common::func::ValueTuple>::into_value((#marshal_result, __hl_readers))
                        }
                    },
                    quote! {
                        ::hyperlight_common::flatbuffer_wrappers::function_types::ValueType::VecBytes,
                        ::hyperlight_common::flatbuffer_wrappers::function_types::ValueType::StreamReaders
                    },
                )
            } else {
                (
                    quote! { <::alloc::vec::Vec<u8> as ::hyperlight_common::func::ValueTuple>::into_value(#marshal_result) },
                    quote! { ::hyperlight_common::flatbuffer_wrappers::function_types::ValueType::VecBytes },
                )
            };

            quote! {
                fn #n(#fc: ::hyperlight_common::flatbuffer_wrappers::function_call::FunctionCall) -> ::hyperlight_guest::error::Result<::hyperlight_common::flatbuffer_wrappers::function_types::Values> {
                    #unmarshal_readers
                    #(#pds)*
                    let mut store = CUR_STORE.lock(); let mut store = store.as_mut().unwrap();
                    let instance = CUR_INSTANCE.lock(); let mut instance = instance.unwrap();
                    let instance_idx = None;
                    #(#get_instance;)*
                    let func_idx = instance.get_export_index(&mut *store, instance_idx.as_ref(), #nlit).ok_or_else(|| #missing_export)?;
                    #function_call
                    ::core::result::Result::Ok(#ret_value)
                }
                ::hyperlight_guest_bin::guest_function::register::register_function(
                    ::hyperlight_guest_bin::guest_function::definition::GuestFunctionDefinition::new(
                        #fname.to_string(),
                        ::alloc::vec![#(#pts),*],
                        ::alloc::vec![#ret_types],
                        #n
                    )
                );
            }
        }
        ExternDesc::Type(_) => {
            // no runtime representation is needed for types
            quote! {}
        }
        ExternDesc::Instance(it) => {
            let wn = split_wit_name(ed.kebab_name);
            let mut path = path.clone();
            path.push(ed.kebab_name.to_string());
            emit_export_instance(s, wn.clone(), path, it)
        }
        ExternDesc::Component(_) => {
            panic!("nested components not yet supported in rust bindings");
        }
    }
}

// Emit code to call the wasmtime function `func_idx` with the arguments
// that `params` evaluates to, and bind its result to `ret`. A sync call goes
// through the runtime's `concurrent::call`, which runs it on a fiber when the
// runtime has `component_model_async`. An async call goes through
// `concurrent::call_async`, and `ret` is a Hyperlight future of the result.
//
// The arguments are evaluated before the call, since they may borrow the
// store to convert streams and futures.
fn emit_wasm_function_call(
    s: &mut State,
    ft: &Func,
    pwts: Vec<TokenStream>,
    params: TokenStream,
) -> (TokenStream, proc_macro2::Ident) {
    let ret = format_ident!("ret");

    // if the result is empty we don't want a return result with `get_typed_func`
    let r = match &ft.result {
        None => quote! { () },
        Some(_) => {
            let r = rtypes::emit_func_result(s, &ft.result);
            quote! { (#r,) }
        }
    };

    let call = match (ft.async_, &ft.result) {
        (false, None) => quote! {
            crate::component::concurrent::call(&func, &mut *store, __hl_params)?;
        },
        (false, Some(_)) => quote! {
            let #ret = crate::component::concurrent::call(&func, &mut *store, __hl_params)?.0;
        },
        (true, None) => quote! {
            let #ret = crate::component::concurrent::call_async(&func, &mut *store, __hl_params, |()| ())?;
        },
        (true, Some(_)) => quote! {
            let #ret = crate::component::concurrent::call_async(&func, &mut *store, __hl_params, |(#ret,)| #ret)?;
        },
    };

    let rwt = quote! {
        let func = instance
            .get_typed_func::<(#(#pwts,)*), #r>(&mut *store, func_idx)
            .map_err(crate::map_wasmtime_error)?;
        let __hl_params = #params;
        #call
    };

    (rwt, ret)
}

// Emit code to register each export of the given instance with the
// wasmtime linker, calling through Hyperlight.
//
// depth: how many instances deep (from the root component) this is,
// used to keep track of which linker instance to register on
fn emit_import_instance<'b>(
    s: &mut State<'_, 'b>,
    wn: WitName,
    depth: u32,
    it: &Instance<'b>,
) -> TokenStream {
    let mut s = s.with_instance(&wn);
    s.cur_helper_mod = Some(kebab_to_namespace(wn.name));
    s.cur_trait = Some(kebab_to_type(wn.name));
    let imports = it
        .exports
        .iter()
        .map(|ed| emit_import_extern_decl(&mut s, depth, ed))
        .collect::<Vec<_>>();
    quote! { #(#imports)* }
}

// Emit code to register each export of the given instance with
// Hyperlight as a callable function.
//
// path: the instance path (from the root component) where this
// definition may be found, used to locate the wasmtime function to
// call.
fn emit_export_instance<'b>(
    s: &mut State<'_, 'b>,
    wn: WitName,
    path: Vec<String>,
    it: &Instance<'b>,
) -> TokenStream {
    let mut s = s.with_instance(&wn);
    s.cur_helper_mod = Some(kebab_to_namespace(wn.name));
    s.cur_trait = Some(kebab_to_type(wn.name));
    let exports = it
        .exports
        .iter()
        .map(|ed| emit_export_extern_decl(&mut s, path.clone(), ed))
        .collect::<Vec<_>>();
    quote! { #(#exports)* }
}

// Emit:
// - a resource table for all resource exported by this component, to
//   keep track of resources sent to the host
// - code to register each import with the wasmtime linker
// - code to register each export with Hyperlight
fn emit_component<'b>(s: &mut State<'_, 'b>, wn: WitName, ct: &Component<'b>) -> TokenStream {
    let mut s = s.with_cursor(wn.namespace_idents());
    let ns = wn.namespace_path();
    let r#trait = kebab_to_type(wn.name);
    let import_trait = format_ident!("{}Imports", r#trait);
    let export_trait = format_ident!("{}Exports", r#trait);
    s.positivity_param = Some(quote! { ::hyperlight_common::component::Positive });

    resource::emit_tables(
        &mut s,
        format_ident!("{}Resources", kebab_to_type(wn.name)),
        quote! { #ns::#import_trait<::hyperlight_common::component::Negative> + ::core::marker::Send + 'static },
        Some(quote! { #ns::#export_trait<::hyperlight_common::component::Positive, I> }),
        true,
    );
    s.root_mod
        .items
        .extend(s.bound_vars.iter().enumerate().map(|(i, _)| {
            let id = format_ident!("HostResource{}", i);
            quote! {
                // this doesn't actually need to be Lift/Lower, but
                // unfortunately the derive macros on the other structs
                // don't (can't? due to lack of type information) properly
                // realise that
                #[derive(::wasmtime::component::ComponentType)]
                #[derive(::wasmtime::component::Lift)]
                #[derive(::wasmtime::component::Lower)]
                #[component(record)]
                struct #id { rep: u32 }
            }
        }));

    s.var_offset = ct.instance.evars.len();
    let imports = ct
        .imports
        .iter()
        .map(|ed| emit_import_extern_decl(&mut s, 0, ed))
        .collect::<Vec<_>>();
    s.var_offset = 0;

    let exports = ct
        .instance
        .unqualified
        .exports
        .iter()
        .map(|ed| emit_export_extern_decl(&mut s, Vec::new(), ed))
        .collect::<Vec<_>>();

    quote! {
        let mut linker = CUR_LINKER.lock(); let mut linker = linker.as_mut().unwrap();
        let mut li0 = linker.root();
        #(#imports)*
        #(#exports)*
    }
}

pub fn emit_toplevel<'b>(s: &mut State<'_, 'b>, n: &str, ct: &Component<'b>) {
    s.is_impl = true;
    let wn = split_wit_name(n);
    let tokens = emit_component(s, wn, ct);
    s.root_mod.items.extend(quote! {
        fn hyperlight_guest_wasm_init() {
            #tokens
        }
    });

    // The runtime has the bridge and concurrent host functions only with the
    // feature, so name the missing feature instead of failing to resolve them.
    if needs_component_model_async(ct) {
        s.root_mod.items.extend(quote! {
            #[cfg(not(feature = "component_model_async"))]
            ::core::compile_error!("this world uses streams, futures, or async functions, which need the `component_model_async` feature");
        });
    }
}
