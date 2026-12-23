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
//    the table of those resources with.)

use hyperlight_component_util::emit::{
    FnName, ResolvedBoundVar, State, WitName, kebab_to_fn, kebab_to_namespace, kebab_to_type,
    kebab_to_var, split_wit_name,
};
use hyperlight_component_util::etypes::{
    Component, Defined, ExternDecl, ExternDesc, Func, Handleable, Instance, TypeBound, Tyvar,
};
use hyperlight_component_util::hl::{
    emit_fn_hl_name, emit_hl_marshal_param, emit_hl_marshal_readers, emit_hl_marshal_result,
    emit_hl_unmarshal_param, emit_hl_unmarshal_readers, emit_hl_unmarshal_result,
    emit_resource_drop_hl_name, has_stream,
};
use hyperlight_component_util::rtypes;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};

/// Whether a parameter of `ft` holds a stream or a future, whose readers a
/// call passes in a list after the parameters.
fn params_have_stream(ft: &Func) -> bool {
    ft.params.iter().any(|p| has_stream(&p.ty))
}

/// Whether the result of `ft` holds a stream or a future, whose readers a call
/// returns in a list next to the result.
fn result_has_stream(ft: &Func) -> bool {
    ft.result.as_ref().is_some_and(has_stream)
}

/// The Rust type of the encoded result of a call of `ft`, with the list of its
/// readers if it holds a stream or a future.
fn emit_encoded_result_type(ft: &Func) -> TokenStream {
    if result_has_stream(ft) {
        quote! { (::alloc::vec::Vec<u8>, ::alloc::vec::Vec<::hyperlight_common::stream::StreamReader<u8>>) }
    } else {
        quote! { ::alloc::vec::Vec<u8> }
    }
}

/// The tuple type in which Wasmtime passes the result of `ft`.
fn emit_wasmtime_result_type(s: &mut State, ft: &Func) -> TokenStream {
    if ft.result.is_none() {
        return quote! { () };
    }

    let rt = rtypes::emit_func_result(s, &ft.result);
    quote! { (#rt,) }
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
/// need Wasmtime's component model async support and Hyperlight's async calls.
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
            let pds = ft
                .params
                .iter()
                .map(|p| kebab_to_var(p.name.name))
                .collect::<Vec<_>>();
            let mut pus = ft
                .params
                .iter()
                .map(|p| emit_hl_marshal_param(s, kebab_to_var(p.name.name), &p.ty))
                .collect::<Vec<_>>();

            // The readers of the streams and futures in the arguments go to
            // the host in a list after them.
            let marshal_readers = if params_have_stream(ft) {
                pus.push(quote! { __hl_readers });
                emit_hl_marshal_readers()
            } else {
                TokenStream::new()
            };

            let ret = format_ident!("__ret");
            let ret_type = emit_encoded_result_type(ft);
            let ur = emit_hl_unmarshal_result(s, ret.clone(), &ft.result);
            let ur = ft.result.as_ref().map(|_| quote! { #ur, });
            let rt = emit_wasmtime_result_type(s, ft);

            if ft.async_ {
                // The bridge converts streams and futures in the store of the
                // call.
                let (accessor, args) = if params_have_stream(ft) {
                    let args = quote! {
                        __hl_accessor.with(|mut __hl_bridge_cx| {
                            #marshal_readers
                            (#(#pus,)*)
                        })
                    };

                    (quote! { __hl_accessor }, args)
                } else {
                    (quote! { _ }, quote! { (#(#pus,)*) })
                };

                // The component runs on while the host works. A failed call
                // traps. Wasmtime and Hyperlight have async calls only with
                // the feature, so without it the statement is compiled out,
                // and the `compile_error!` stays the only error.
                quote! {
                    #[cfg(feature = "component_model_async")]
                    #li.func_wrap_concurrent::<(#(#pts,)*), #rt, _>(#edkn, |#accessor, (#(#pds,)*)| {
                        let __hl_args = #args;

                        ::alloc::boxed::Box::pin(async move {
                            ::hyperlight_guest_bin::host_comm::call_host_async_with(
                                #fname,
                                __hl_args,
                                |#ret: #ret_type| (#ur),
                            )
                            .await
                            .map_err(|e| ::wasmtime::format_err!("async import {} failed: {}", #fname, e.message))
                        })
                    }).unwrap();
                }
            } else {
                // The readers of the streams and futures in the result come
                // back in a list next to it.
                let unmarshal_readers = if result_has_stream(ft) {
                    let unmarshal_readers = emit_hl_unmarshal_readers();

                    quote! {
                        let (#ret, __hl_readers) = #ret;
                        #unmarshal_readers
                    }
                } else {
                    TokenStream::new()
                };

                // The bridge converts streams and futures in the store of the
                // call.
                let cx = if params_have_stream(ft) || result_has_stream(ft) {
                    quote! { mut __hl_bridge_cx }
                } else {
                    quote! { _ }
                };

                quote! {
                    #li.func_wrap::<_, (#(#pts,)*), #rt>(#edkn, |#cx, (#(#pds,)*)| {
                        #marshal_readers
                        let #ret = ::hyperlight_guest_bin::host_comm::call_host::<#ret_type>(#fname, (#(#pus,)*)).unwrap();
                        #unmarshal_readers
                        ::core::result::Result::Ok((#ur))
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

                // Wasmtime runs the destructor when the component drops a
                // handle that it owns.
                let dtor = match emit_resource_drop_hl_name(&s.bound_vars[rtidx as usize]) {
                    Some(hln) => quote! {
                        |_, __rep| {
                            ::hyperlight_guest_bin::host_comm::post_host(
                                #hln,
                                ::alloc::vec::Vec::from(u32::to_le_bytes(__rep)),
                            )
                            .map_err(|e| ::wasmtime::Error::msg(::alloc::format!("{} failed: {}", #hln, e.message)))
                        }
                    },
                    None => quote! { |_, _| ::core::result::Result::Ok(()) },
                };

                quote! {
                    #li.resource(#edkn, ::wasmtime::component::ResourceType::host::<#rtid>(), #dtor).unwrap();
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
            if let FnName::Associated(_, _) = kebab_to_fn(ed.kebab_name) {
                panic!("resources exported from wasm not yet supported");
            }

            let fname = emit_fn_hl_name(s, ed.kebab_name);
            let nlit = ed.kebab_name;
            let pts = ft
                .params
                .iter()
                .map(|p| rtypes::emit_value(s, &p.ty))
                .collect::<Vec<_>>();
            let mut pds = ft
                .params
                .iter()
                .map(|p| {
                    let id = kebab_to_var(p.name.name);
                    quote! { #id: ::alloc::vec::Vec<u8> }
                })
                .collect::<Vec<_>>();
            let pus = ft
                .params
                .iter()
                .map(|p| emit_hl_unmarshal_param(s, kebab_to_var(p.name.name), &p.ty))
                .collect::<Vec<_>>();

            // The readers of the streams and futures in the arguments come
            // from the host in a list after them, and the bridge converts
            // them in the store of the call.
            let (unmarshal_readers, params) = if params_have_stream(ft) {
                pds.push(quote! {
                    __hl_readers: ::alloc::vec::Vec<::hyperlight_common::stream::StreamReader<u8>>
                });

                (
                    emit_hl_unmarshal_readers(),
                    quote! {
                        {
                            let mut __hl_bridge_cx = &mut *__store;
                            (#(#pus,)*)
                        }
                    },
                )
            } else {
                (TokenStream::new(), quote! { (#(#pus,)*) })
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
                let __instance_idx = ::core::option::Option::Some(__instance.get_export_index(&mut *__store, __instance_idx.as_ref(), #export).ok_or_else(|| #missing_export)?);
            }).collect::<Vec<_>>();

            let ret = format_ident!("__ret");
            let ret_pat = ft.result.as_ref().map(|_| quote! { #ret, });
            let rt = emit_wasmtime_result_type(s, ft);
            let marshal_result = emit_hl_marshal_result(s, ret.clone(), &ft.result);

            // The arguments are evaluated before the call, since they may
            // borrow the store to convert streams and futures.
            let prepare_call = quote! {
                #unmarshal_readers
                let mut __store = CUR_STORE.lock();
                let __store = __store.as_mut().unwrap();
                let __instance = CUR_INSTANCE.lock().unwrap();
                let __instance_idx = ::core::option::Option::None;
                #(#get_instance)*
                let __func_idx = __instance.get_export_index(&mut *__store, __instance_idx.as_ref(), #nlit).ok_or_else(|| #missing_export)?;
                let __func = __instance
                    .get_typed_func::<(#(#pts,)*), #rt>(&mut *__store, __func_idx)
                    .map_err(crate::map_wasmtime_error)?;
                let __hl_params = #params;
            };

            if ft.async_ {
                // The lock of the store drops before the task awaits the call.
                quote! {
                    #[cfg(feature = "component_model_async")]
                    ::hyperlight_guest_bin::guest_function::register::register_async_fn(#fname, |#(#pds),*| async move {
                        let __call = {
                            #prepare_call
                            crate::component::concurrent::call_async(&__func, &mut *__store, __hl_params, |(#ret_pat)| #marshal_result)?
                        };

                        __call.await
                    });
                }
            } else {
                // The readers of the streams and futures in the result go to
                // the host in a list next to it.
                let marshal_result = if result_has_stream(ft) {
                    let marshal_readers = emit_hl_marshal_readers();

                    quote! {
                        {
                            let mut __hl_bridge_cx = &mut *__store;
                            #marshal_readers
                            (#marshal_result, __hl_readers)
                        }
                    }
                } else {
                    marshal_result
                };
                let ret_type = emit_encoded_result_type(ft);

                quote! {
                    ::hyperlight_guest_bin::guest_function::register::register_fn(#fname, |#(#pds),*| -> ::hyperlight_guest::error::Result<#ret_type> {
                        #prepare_call
                        let (#ret_pat) = crate::component::concurrent::call(&__func, &mut *__store, __hl_params)?;
                        ::core::result::Result::Ok(#marshal_result)
                    });
                }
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
// - code to register each import with the wasmtime linker
// - code to register each export with Hyperlight
fn emit_component<'b>(s: &mut State<'_, 'b>, wn: WitName, ct: &Component<'b>) -> TokenStream {
    let mut s = s.with_cursor(wn.namespace_idents());
    s.positivity_param = Some(quote! { ::hyperlight_common::component::Positive });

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

    // The runtime has the bridge and async calls only with the feature, so name
    // the missing feature instead of failing to resolve them.
    if needs_component_model_async(ct) {
        s.root_mod.items.extend(quote! {
            #[cfg(not(feature = "component_model_async"))]
            ::core::compile_error!("this world uses streams, futures, or async functions, which need the `component_model_async` feature");
        });
    }
}
