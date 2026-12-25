//! Derive macros for Rustify route contracts.

use proc_macro::TokenStream;
use proc_macro2::{Literal, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::{
    Data, DeriveInput, Expr, ExprLit, Fields, Ident, Lit, LitInt, Meta, Token, Type, UnOp,
    parse_macro_input,
};

/// Derive the `Input` contract trait for a named struct.
///
/// Each field must be annotated with exactly one of:
///
/// - `#[input(path)]` — decode a path parameter with the same name;
/// - `#[input(query)]` — decode query values with the same name;
/// - `#[input(body)]` — deserialize the JSON request body. At most one field may use
///   this attribute.
///
/// Path and query fields may add scalar constraints to the same attribute:
/// `min = 1`, `max = 10`, `min_len = 1`, and `max_len = 64`. Numeric bounds
/// apply to numeric types (including `Option<T>`); length bounds apply to
/// `String` (Unicode scalar values) and `Vec<T>` (element count), including
/// their `Option<T>` forms. Body fields do not accept constraints.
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

#[derive(Clone)]
enum BoundLiteral {
    Integer(i128),
    Float(f64),
}

impl BoundLiteral {
    fn tokens(&self) -> TokenStream2 {
        match self {
            Self::Integer(value) if *value < 0 => {
                let magnitude = value.unsigned_abs() as i128;
                let magnitude = Literal::i128_suffixed(magnitude);
                quote!(-#magnitude)
            }
            Self::Integer(value) => {
                let magnitude = Literal::i128_suffixed(*value);
                quote!(#magnitude)
            }
            Self::Float(value) if *value < 0.0 => {
                let magnitude = Literal::f64_suffixed(-*value);
                quote!(-#magnitude)
            }
            Self::Float(value) => {
                let magnitude = Literal::f64_suffixed(*value);
                quote!(#magnitude)
            }
        }
    }

    fn input_bound_tokens(&self) -> TokenStream2 {
        let value = self.tokens();
        match self {
            Self::Integer(_) => quote!(::rustify::InputBound::Integer(#value)),
            Self::Float(_) => quote!(::rustify::InputBound::Float(#value)),
        }
    }

    fn message_value(&self) -> String {
        match self {
            Self::Integer(value) => value.to_string(),
            Self::Float(value) => value.to_string(),
        }
    }
}

#[derive(Default)]
struct Constraints {
    min: Option<BoundLiteral>,
    max: Option<BoundLiteral>,
    min_len: Option<usize>,
    max_len: Option<usize>,
}

impl Constraints {
    fn is_empty(&self) -> bool {
        self.min.is_none() && self.max.is_none() && self.min_len.is_none() && self.max_len.is_none()
    }
}

struct InputArgs {
    source: Source,
    constraints: Constraints,
}

impl Parse for InputArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let source: Ident = input.parse()?;
        let source = source_from_ident(&source)?;
        let mut constraints = Constraints::default();

        while !input.is_empty() {
            input.parse::<Token![,]>()?;
            if input.is_empty() {
                break;
            }
            let key: Ident = input.parse()?;
            input.parse::<Token![=]>()?;
            match key.to_string().as_str() {
                "min" => {
                    if constraints.min.is_some() {
                        return Err(syn::Error::new_spanned(&key, "duplicate `min` constraint"));
                    }
                    let expression: Expr = input.parse()?;
                    constraints.min = Some(numeric_bound(&expression)?);
                }
                "max" => {
                    if constraints.max.is_some() {
                        return Err(syn::Error::new_spanned(&key, "duplicate `max` constraint"));
                    }
                    let expression: Expr = input.parse()?;
                    constraints.max = Some(numeric_bound(&expression)?);
                }
                "min_len" => {
                    if constraints.min_len.is_some() {
                        return Err(syn::Error::new_spanned(
                            &key,
                            "duplicate `min_len` constraint",
                        ));
                    }
                    let value: LitInt = input.parse()?;
                    constraints.min_len = Some(length_bound(&value)?);
                }
                "max_len" => {
                    if constraints.max_len.is_some() {
                        return Err(syn::Error::new_spanned(
                            &key,
                            "duplicate `max_len` constraint",
                        ));
                    }
                    let value: LitInt = input.parse()?;
                    constraints.max_len = Some(length_bound(&value)?);
                }
                other => {
                    return Err(syn::Error::new_spanned(
                        &key,
                        format!(
                            "unsupported input attribute `{other}`; expected min, max, min_len, or max_len"
                        ),
                    ));
                }
            }
        }

        Ok(Self {
            source,
            constraints,
        })
    }
}

struct FieldSpec<'a> {
    ident: &'a Ident,
    ty: &'a Type,
    name: String,
    source: Source,
    constraints: Constraints,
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
        let (source, constraints) = field_source(field)?;
        if matches!(source, Source::Body) {
            body_count += 1;
            if body_count > 1 {
                return Err(syn::Error::new_spanned(
                    field,
                    "an Input contract may have at most one #[body] field",
                ));
            }
            if !constraints.is_empty() {
                return Err(syn::Error::new_spanned(
                    field,
                    "min/max/min_len/max_len constraints apply only to path and query fields",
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
            constraints,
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
        let checks = constraint_checks(spec);
        let success = if checks.is_empty() {
            quote! {
                ::core::option::Option::Some(value)
            }
        } else {
            quote! {
                {
                    let mut __rustify_checked_value = ::core::option::Option::Some(value);
                    #(#checks)*
                    __rustify_checked_value
                }
            }
        };
        value_bindings.push(quote! {
            let #value_ident: ::core::option::Option<#ty> = match #parsed {
                ::core::result::Result::Ok(value) => #success,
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

fn constraint_checks(spec: &FieldSpec) -> Vec<TokenStream2> {
    if spec.constraints.is_empty() {
        return Vec::new();
    }
    let source = match spec.source {
        Source::Path => "path",
        Source::Query => "query",
        Source::Body => return Vec::new(),
    };
    let pointer = format!("#/{source}/{}", spec.name);
    let mut checks = Vec::new();

    if let Some(min) = &spec.constraints.min {
        let bound = min.input_bound_tokens();
        let message = format!("must be at least {}", min.message_value());
        checks.push(quote! {
            if let ::core::option::Option::Some(__rustify_checked) = __rustify_checked_value.as_ref() {
                if !::rustify::NumericConstraint::check_min(__rustify_checked, #bound) {
                    __rustify_errors.push(::rustify::ValidationIssue::new(
                        #pointer,
                        "minimum",
                        #message,
                    ));
                    __rustify_checked_value = ::core::option::Option::None;
                }
            }
        });
    }
    if let Some(max) = &spec.constraints.max {
        let bound = max.input_bound_tokens();
        let message = format!("must be at most {}", max.message_value());
        checks.push(quote! {
            if let ::core::option::Option::Some(__rustify_checked) = __rustify_checked_value.as_ref() {
                if !::rustify::NumericConstraint::check_max(__rustify_checked, #bound) {
                    __rustify_errors.push(::rustify::ValidationIssue::new(
                        #pointer,
                        "maximum",
                        #message,
                    ));
                    __rustify_checked_value = ::core::option::Option::None;
                }
            }
        });
    }
    if let Some(min_len) = spec.constraints.min_len {
        let bound = Literal::usize_suffixed(min_len);
        let message = format!("length must be at least {min_len}");
        checks.push(quote! {
            if let ::core::option::Option::Some(__rustify_checked) = __rustify_checked_value.as_ref() {
                if !::rustify::LengthConstraint::check_min_len(__rustify_checked, #bound) {
                    __rustify_errors.push(::rustify::ValidationIssue::new(
                        #pointer,
                        "min_length",
                        #message,
                    ));
                    __rustify_checked_value = ::core::option::Option::None;
                }
            }
        });
    }
    if let Some(max_len) = spec.constraints.max_len {
        let bound = Literal::usize_suffixed(max_len);
        let message = format!("length must be at most {max_len}");
        checks.push(quote! {
            if let ::core::option::Option::Some(__rustify_checked) = __rustify_checked_value.as_ref() {
                if !::rustify::LengthConstraint::check_max_len(__rustify_checked, #bound) {
                    __rustify_errors.push(::rustify::ValidationIssue::new(
                        #pointer,
                        "max_length",
                        #message,
                    ));
                    __rustify_checked_value = ::core::option::Option::None;
                }
            }
        });
    }

    checks
}

fn field_source(field: &syn::Field) -> syn::Result<(Source, Constraints)> {
    let mut combined: Option<(Source, Constraints)> = None;

    for attribute in &field.attrs {
        if !attribute.path().is_ident("input") {
            continue;
        }
        if combined.is_some() {
            return Err(syn::Error::new_spanned(
                attribute,
                "a field may have only one #[input(...)] source",
            ));
        }
        if !matches!(attribute.meta, Meta::List(_)) {
            return Err(syn::Error::new_spanned(
                attribute,
                "use #[input(path)], #[input(query)], or #[input(body)]",
            ));
        }
        let args: InputArgs = attribute.parse_args()?;
        combined = Some((args.source, args.constraints));
    }

    combined.ok_or_else(|| {
        syn::Error::new_spanned(
            field,
            "each Input field needs #[input(path)], #[input(query)], or #[input(body)]",
        )
    })
}

fn source_from_ident(source: &Ident) -> syn::Result<Source> {
    match source.to_string().as_str() {
        "path" => Ok(Source::Path),
        "query" => Ok(Source::Query),
        "body" => Ok(Source::Body),
        _ => Err(syn::Error::new_spanned(
            source,
            "input source must be path, query, or body",
        )),
    }
}

fn numeric_bound(expression: &Expr) -> syn::Result<BoundLiteral> {
    let (negative, literal) = match expression {
        Expr::Lit(ExprLit { lit, .. }) => (false, lit),
        Expr::Unary(unary) if matches!(unary.op, UnOp::Neg(_)) => match &*unary.expr {
            Expr::Lit(ExprLit { lit, .. }) => (true, lit),
            _ => {
                return Err(syn::Error::new_spanned(
                    expression,
                    "numeric constraint must be a numeric literal",
                ));
            }
        },
        _ => {
            return Err(syn::Error::new_spanned(
                expression,
                "numeric constraint must be a numeric literal",
            ));
        }
    };

    match literal {
        Lit::Int(value) => {
            let magnitude = value.base10_parse::<i128>().map_err(|_| {
                syn::Error::new_spanned(value, "constraint must fit in a signed 128-bit integer")
            })?;
            let value = if negative {
                magnitude
                    .checked_neg()
                    .ok_or_else(|| syn::Error::new_spanned(value, "constraint is out of range"))?
            } else {
                magnitude
            };
            Ok(BoundLiteral::Integer(value))
        }
        Lit::Float(value) => {
            let magnitude = value.base10_parse::<f64>().map_err(|_| {
                syn::Error::new_spanned(value, "constraint must be a finite number")
            })?;
            if !magnitude.is_finite() {
                return Err(syn::Error::new_spanned(
                    value,
                    "constraint must be a finite number",
                ));
            }
            Ok(BoundLiteral::Float(if negative {
                -magnitude
            } else {
                magnitude
            }))
        }
        _ => Err(syn::Error::new_spanned(
            literal,
            "numeric constraint must be an integer or floating-point literal",
        )),
    }
}

fn length_bound(value: &LitInt) -> syn::Result<usize> {
    value.base10_parse::<usize>().map_err(|_| {
        syn::Error::new_spanned(
            value,
            "length constraint must be a non-negative integer that fits usize",
        )
    })
}
