use proc_macro::TokenStream;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Fields, GenericArgument, PathArguments, Type, parse_macro_input};

/// Derives field lenses for a struct.
///
/// For each named field in the struct, this derive macro generates:
/// A. A zero-sized lens struct implementing `Lens<StructName, FieldType>`.
/// B. An associated constant on the struct matching the field's name (e.g. `AppState::my_field`)
///    that provides a static reference to the lens. For a `Signal<T>` field, the constant
///    is named `<field>_lens` instead: `#[derive(Observable)]` names a getter after the
///    field, and a struct may derive both.
///
/// # Example
///
/// (Not compiled here: a proc-macro crate cannot depend on `mtk` itself.)
/// ```ignore
/// use mtk::Lens;
///
/// #[derive(Lens)]
/// struct AppState {
///     pub click_count: i32,
///     pub dark_mode: bool,
/// }
///
/// // Enables passing field lenses directly into views:
/// // my_view.adapt(AppState::click_count, AppMsg::CounterEvent)
/// ```
#[proc_macro_derive(Lens)]
pub fn derive_lens(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let name = &input.ident;
    let vis = &input.vis;

    let mut generated = Vec::new();

    if let Data::Struct(data_struct) = &input.data
        && let Fields::Named(fields) = &data_struct.fields
    {
        for field in &fields.named {
            let field_name = field.ident.as_ref().unwrap();
            let field_type = &field.ty;

            let lens_name = quote::format_ident!("{}_{}_lens", name, field_name);

            let const_name = if extract_signal_inner(field_type).is_some() {
                format_ident!("{}_lens", field_name)
            } else {
                field_name.clone()
            };

            let lens = quote! {
                #[allow(non_camel_case_types)]
                #vis struct #lens_name;

                impl ::mtk::ui::Lens<#name, #field_type> for #lens_name {
                    fn get<'a>(&self, outer: &'a #name) -> &'a #field_type {
                        &outer.#field_name
                    }
                }

                impl #name {
                    #[allow(non_upper_case_globals)]
                    #vis const #const_name: #lens_name = #lens_name;
                }
            };

            generated.push(lens);
        }
    }

    let expanded = quote! {
        #(#generated)*
    };

    TokenStream::from(expanded)
}

fn extract_signal_inner(ty: &Type) -> Option<&Type> {
    let Type::Path(tp) = ty else {
        return None;
    };
    let last = tp.path.segments.last()?;
    if last.ident != "Signal" {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &last.arguments else {
        return None;
    };
    match args.args.first()? {
        GenericArgument::Type(inner) => Some(inner),
        _ => None,
    }
}

/// Derives ergonomic getters, setters, updaters, and signal accessors for `Signal<T>` fields.
///
/// For a field `count: Signal<i32>`, this generates, with the field's visibility:
/// - `count() -> i32`: a tracked, cloning read.
/// - `with_count(|&i32| ..)`: a tracked read by reference.
/// - `set_count(i32)`: a write that is ignored if the value is equal.
/// - `update_count(|&mut i32| ..)`: a write in place, which always notifies.
/// - `count_signal() -> Signal<i32>`: a clone of the handle.
///
/// Supported field attributes under `#[observable(...)]`:
/// - `skip`: do not generate accessors for this field.
/// - `always`: `set_<field>` uses `set_unconditional` instead of `set`. Required
///   if `T` is not `PartialEq`.
/// - `no_clone`: omit the cloning `<field>(&self) -> T` getter. Required if `T`
///   is not `Clone`.
///
/// Signal fields are recognized by the type's name, `Signal`, so a type alias is
/// not. Other fields are ignored, as are enums and tuple structs.
///
/// A struct can derive [`Lens`](derive@Lens) too: its constants for signal fields
/// are named `<field>_lens`, which leaves `<field>` to the getter.
///
/// # Example
///
/// (Not compiled here: a proc-macro crate cannot depend on `mtk` itself.)
/// ```ignore
/// use mtk::{Observable, Signal};
///
/// #[derive(Clone, Default, Observable)]
/// struct Player {
///     volume: Signal<f32>,
/// }
///
/// let player = Player::default();
/// player.set_volume(0.5);
/// assert_eq!(player.volume(), 0.5);
/// ```
#[proc_macro_derive(Observable, attributes(observable))]
pub fn derive_observable(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();

    let mut methods = Vec::new();

    if let Data::Struct(data_struct) = &input.data
        && let Fields::Named(fields) = &data_struct.fields
    {
        for field in &fields.named {
            let Some(field_name) = field.ident.as_ref() else {
                continue;
            };
            let Some(inner_ty) = extract_signal_inner(&field.ty) else {
                continue;
            };

            let mut skip = false;
            let mut always = false;
            let mut no_clone = false;

            for attr in &field.attrs {
                if !attr.path().is_ident("observable") {
                    continue;
                }
                if let Err(err) = attr.parse_nested_meta(|meta| {
                    if meta.path.is_ident("skip") {
                        skip = true;
                        Ok(())
                    } else if meta.path.is_ident("always") {
                        always = true;
                        Ok(())
                    } else if meta.path.is_ident("no_clone") {
                        no_clone = true;
                        Ok(())
                    } else {
                        Err(meta.error("unsupported #[observable(...)] attribute"))
                    }
                }) {
                    return err.to_compile_error().into();
                }
            }

            if skip {
                continue;
            }

            let vis = &field.vis;
            let with_fn = format_ident!("with_{}", field_name);
            let set_fn = format_ident!("set_{}", field_name);
            let update_fn = format_ident!("update_{}", field_name);
            let signal_fn = format_ident!("{}_signal", field_name);
            let set_method = if always {
                format_ident!("set_unconditional")
            } else {
                format_ident!("set")
            };

            let set_clause = if always {
                quote! {}
            } else {
                quote! { where #inner_ty: ::core::cmp::PartialEq }
            };

            if !no_clone {
                methods.push(quote! {
                    #vis fn #field_name(&self) -> #inner_ty
                    where
                        #inner_ty: ::core::clone::Clone,
                    {
                        self.#field_name.get()
                    }
                });
            }

            methods.push(quote! {
                #vis fn #with_fn<R>(&self, f: impl ::core::ops::FnOnce(&#inner_ty) -> R) -> R {
                    self.#field_name.with(f)
                }

                #vis fn #set_fn(&self, value: #inner_ty) #set_clause {
                    self.#field_name.#set_method(value);
                }

                #vis fn #update_fn(&self, f: impl ::core::ops::FnOnce(&mut #inner_ty)) {
                    self.#field_name.update(f);
                }

                #vis fn #signal_fn(&self) -> ::mtk::ui::reactive::Signal<#inner_ty> {
                    self.#field_name.clone()
                }
            });
        }
    }

    let expanded = quote! {
        impl #impl_generics #name #ty_generics #where_clause {
            #(#methods)*
        }
    };

    TokenStream::from(expanded)
}
