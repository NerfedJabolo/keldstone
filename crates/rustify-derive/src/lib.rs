//! Derive macros for Rustify route contracts.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::{Attribute, Data, DeriveInput, Fields, Ident, Meta, Type, parse_macro_input};

/// Derive the `Input` contract trait for a named struct.
///
/// Each field must be annotated with exactly one of:
///
/// - `#[input(path)]` — decode a path parameter with the same name;
/// - `#[input(query)]` — decode query values with the same name;
/// - `#[input(body)]` — deserialize the JSON request body. At most one field may use
///   this attribute.
///
/// The derive requires no generics and currently uses field names as wire
/// names. The generated implementation refers to the facade crate as
/// `::rustify`.
#[proc_macro_derive(Input, attributes(input))]
pub fn derive_input(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand(input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Path,
    Query,
    Body,
}

struct FieldSpec<'a> {
    ident: &'a Ident,
    ty: &'a Type,
    name: String,
    source: Source,
}

fn expand(input: DeriveInput) -> syn::Result<TokenStream2> {
    if !input.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(
            &input.generics,
            "Input derive does not support generics",
        ));
    }

    let name = &input.ident;
    let data = match &input.data {
        Data::Struct(data) => data,
        Data::Enum(_) => {
            return Err(syn::Error::new_spanned(
                name,
                "Input derive supports only named-field structs",
            ));
        }
        Data::Union(_) => {
            return Err(syn::Error::new_spanned(
                name,
                "Input derive supports only named-field structs",
            ));
        }
    };
    let fields = match &data.fields {
        Fields::Named(fields) => &fields.named,
        Fields::Unit | Fields::Unnamed(_) => {
            return Err(syn::Error::new_spanned(
                &data.fields,
                "Input derive supports only named-field structs",
            ));
        }
    };

    let mut specs = Vec::with_capacity(fields.len());
    let mut body_count = 0usize;

    for field in fields {
        let ident = field.ident.as_ref().expect("named field");
        let source = field_source(field)?;
        if matches!(source, Source::Body) {
            body_count += 1;
            if body_count > 1 {
                return Err(syn::Error::new_spanned(
                    field,
                    "an Input contract may have at most one #[body] field",
                ));
            }
        }

        let raw_name = ident.to_string();
        let name = raw_name.strip_prefix("r#").unwrap_or(&raw_name).to_owned();
        specs.push(FieldSpec {
            ident,
            ty: &field.ty,
            name,
            source,
        });
    }

    let path_names: Vec<&str> = specs
        .iter()
        .filter(|spec| matches!(spec.source, Source::Path))
        .map(|spec| spec.name.as_str())
        .collect();
    let query_names: Vec<&str> = specs
        .iter()
        .filter(|spec| matches!(spec.source, Source::Query))
        .map(|spec| spec.name.as_str())
        .collect();
    let has_body = body_count == 1;

    let schema_fields = |source: Source| {
        specs
            .iter()
            .filter(move |spec| spec.source == source)
            .map(|spec| {
                let ty = spec.ty;
                let field_name = spec.name.as_str();
                quote! {
                    ::rustify::InputField {
                        name: ::std::string::String::from(#field_name),
                        optional: <#ty as ::rustify::FromInput>::OPTIONAL,
                        repeated: <#ty as ::rustify::FromInput>::REPEATED,
                        schema: ::rustify::schema::document_for::<#ty>(),
                    }
                }
            })
            .collect::<Vec<_>>()
    };
    let path_schemas = schema_fields(Source::Path);
    let query_schemas = schema_fields(Source::Query);
    let body_schema = specs
        .iter()
        .find(|spec| matches!(spec.source, Source::Body))
        .map(|spec| {
            let ty = spec.ty;
            let field_name = spec.name.as_str();
            quote! {
                ::core::option::Option::Some(::rustify::InputBody {
                    name: ::std::string::String::from(#field_name),
                    schema: ::rustify::schema::document_for::<#ty>(),
                })
            }
        })
        .unwrap_or_else(|| quote! { ::core::option::Option::None });

    let mut value_bindings = Vec::with_capacity(specs.len());
    let mut initializers = Vec::with_capacity(specs.len());
    for (index, spec) in specs.iter().enumerate() {
        let ident = spec.ident;
        let ty = spec.ty;
        let field_name = spec.name.as_str();
        let value_ident = format_ident!("__rustify_value_{index}");
        let parsed = match spec.source {
            Source::Path => quote! {
                __rustify_raw.parse_path::<#ty>(#field_name)
            },
            Source::Query => quote! {
                __rustify_raw.parse_query::<#ty>(#field_name)
            },
            Source::Body => quote! {
                __rustify_raw.parse_body::<#ty>()
            },
        };
        value_bindings.push(quote! {
            let #value_ident: ::core::option::Option<#ty> = match #parsed {
                ::core::result::Result::Ok(value) => {
                    ::core::option::Option::Some(value)
                }
                ::core::result::Result::Err(issue) => {
                    __rustify_errors.push(issue);
                    ::core::option::Option::None
                }
            };
        });
        initializers.push(quote! {
            #ident: #value_ident.expect("successful input field decode")
        });
    }

    let decode_body = if specs.is_empty() {
        quote! {
            ::core::result::Result::Ok(Self {})
        }
    } else {
        quote! {
            let mut __rustify_errors = ::std::vec::Vec::new();
            #(#value_bindings)*
            if !__rustify_errors.is_empty() {
                return ::core::result::Result::Err(
                    ::rustify::ValidationErrors::new(__rustify_errors),
                );
            }
            ::core::result::Result::Ok(Self {
                #(#initializers),*
            })
        }
    };

    Ok(quote! {
        impl ::rustify::Input for #name {
            const PATH_FIELDS: &'static [&'static str] = &[#(#path_names),*];
            const QUERY_FIELDS: &'static [&'static str] = &[#(#query_names),*];
            const HAS_BODY: bool = #has_body;

            fn contract() -> ::core::option::Option<::rustify::InputContract> {
                ::core::option::Option::Some(::rustify::InputContract {
                    path: ::std::vec![#(#path_schemas),*],
                    query: ::std::vec![#(#query_schemas),*],
                    body: #body_schema,
                })
            }

            fn decode(
                __rustify_raw: ::rustify::RawInput<'_>,
            ) -> ::core::result::Result<Self, ::rustify::ValidationErrors> {
                #decode_body
            }
        }
    })
}

fn field_source(field: &syn::Field) -> syn::Result<Source> {
    let mut source: Option<Source> = None;

    for attribute in &field.attrs {
        let Some(candidate) = source_from_attribute(attribute)? else {
            continue;
        };
        if source.is_some() {
            return Err(syn::Error::new_spanned(
                attribute,
                "a field may have only one #[input(...)] source",
            ));
        }
        source = Some(candidate);
    }

    source.ok_or_else(|| {
        syn::Error::new_spanned(
            field,
            "each Input field needs #[input(path)], #[input(query)], or #[input(body)]",
        )
    })
}

fn source_from_attribute(attribute: &Attribute) -> syn::Result<Option<Source>> {
    if !attribute.path().is_ident("input") {
        return Ok(None);
    }

    if !matches!(attribute.meta, Meta::List(_)) {
        return Err(syn::Error::new_spanned(
            attribute,
            "use #[input(path)], #[input(query)], or #[input(body)]",
        ));
    }

    let source: Ident = attribute.parse_args().map_err(|_| {
        syn::Error::new_spanned(
            attribute,
            "use #[input(path)], #[input(query)], or #[input(body)]",
        )
    })?;

    match source.to_string().as_str() {
        "path" => Ok(Some(Source::Path)),
        "query" => Ok(Some(Source::Query)),
        "body" => Ok(Some(Source::Body)),
        _ => Err(syn::Error::new_spanned(
            source,
            "input source must be path, query, or body",
        )),
    }
}
