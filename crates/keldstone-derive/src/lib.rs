//! Derive macros for Keldstone route contracts.

use proc_macro::TokenStream;
use proc_macro2::{Literal, TokenStream as TokenStream2};
use quote::{ToTokens, format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{
    Attribute, Data, DeriveInput, Expr, ExprLit, Fields, Ident, Lit, LitInt, LitStr, Meta, Token,
    Type, UnOp, bracketed, parse_macro_input,
};

const SUPPORTED_FORMATS: &[&str] = &["email", "ip", "ipv4", "ipv6", "uuid"];

/// Derive the `Input` contract trait for a named struct.
///
/// Each field must be annotated with exactly one of:
///
/// - `#[input(path)]` — decode a path parameter with the same name;
/// - `#[input(query)]` — decode query values with the same name;
/// - `#[input(header)]` or `#[input(header = "wire-name")]` — decode a header;
/// - `#[input(cookie)]` or `#[input(cookie = "wire-name")]` — decode a cookie;
/// - `#[input(body)]` — deserialize the JSON request body. At most one field may use
///   this attribute.
/// - `#[input(file)]` or `#[input(file = "wire-name")]` — collect a multipart
///   file field into `Upload`, `Option<Upload>`, `Vec<Upload>`, or
///   `Option<Vec<Upload>>`.
///
/// Path, query, header, and cookie fields may add scalar constraints to the
/// same attribute: `min = 1`, `max = 10`, `min_len = 1`, `max_len = 64`,
/// `pattern = "..."`, `format = "email" | "uuid" | "ip" | "ipv4" | "ipv6"`,
/// and `in = ["a", "b"]`. Numeric bounds apply to numeric types (including
/// `Option<T>`); length, pattern, format, and allow-list constraints apply to
/// `String`, `Option<String>`, and `Vec<String>` forms. The `pattern`, `format`,
/// and body `validate` features require the facade's `validation` feature.
///
/// Use `rename = "wire-name"` for path/query/body fields, or the immediate
/// `header = "..."`/`cookie = "..."` form, to override the wire name.
///
/// The derive requires no generics. The generated implementation refers to the
/// facade crate as `::keldstone`.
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
    Header,
    Cookie,
    Body,
    File,
}

impl Source {
    fn part(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Query => "query",
            Self::Header => "headers",
            Self::Cookie => "cookies",
            Self::Body => "body",
            Self::File => "files",
        }
    }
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
            Self::Integer(_) => quote!(::keldstone::InputBound::Integer(#value)),
            Self::Float(_) => quote!(::keldstone::InputBound::Float(#value)),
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
    pattern: Option<String>,
    format: Option<String>,
    one_of: Option<Vec<String>>,
}

impl Constraints {
    fn is_empty(&self) -> bool {
        self.min.is_none()
            && self.max.is_none()
            && self.min_len.is_none()
            && self.max_len.is_none()
            && self.pattern.is_none()
            && self.format.is_none()
            && self.one_of.is_none()
    }
}

struct InputArgs {
    source: Source,
    wire_name: Option<String>,
    body_format: Option<String>,
    constraints: Constraints,
    validate_body: bool,
}

impl Parse for InputArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let source_ident: Ident = input.parse()?;
        let source = source_from_ident(&source_ident)?;
        let mut wire_name = None;

        if matches!(source, Source::Header | Source::Cookie | Source::File) && input.peek(Token![=])
        {
            input.parse::<Token![=]>()?;
            let value: LitStr = input.parse()?;
            wire_name = Some(value.value());
        }

        let mut constraints = Constraints::default();
        let mut body_format = None;
        let mut validate_body = false;

        while !input.is_empty() {
            input.parse::<Token![,]>()?;
            if input.is_empty() {
                break;
            }

            if input.peek(Token![in]) {
                input.parse::<Token![in]>()?;
                input.parse::<Token![=]>()?;
                if constraints.one_of.is_some() {
                    return Err(syn::Error::new_spanned(
                        &source_ident,
                        "duplicate `in` constraint",
                    ));
                }
                let content;
                bracketed!(content in input);
                let values: Punctuated<LitStr, Token![,]> =
                    content.parse_terminated(|input| input.parse(), Token![,])?;
                if values.is_empty() {
                    return Err(syn::Error::new_spanned(
                        &source_ident,
                        "an `in` allow-list must contain at least one value",
                    ));
                }
                constraints.one_of = Some(values.iter().map(LitStr::value).collect());
                continue;
            }

            let key: Ident = input.parse()?;
            let key_name = key.to_string();

            if key_name == "validate" {
                if input.peek(Token![=]) {
                    return Err(syn::Error::new_spanned(
                        &key,
                        "`validate` does not take a value",
                    ));
                }
                if validate_body {
                    return Err(syn::Error::new_spanned(&key, "duplicate `validate` flag"));
                }
                validate_body = true;
                continue;
            }

            input.parse::<Token![=]>()?;
            match key_name.as_str() {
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
                "rename" => {
                    if wire_name.is_some() {
                        return Err(syn::Error::new_spanned(
                            &key,
                            "field wire name was specified more than once",
                        ));
                    }
                    let value: LitStr = input.parse()?;
                    if value.value().is_empty() {
                        return Err(syn::Error::new_spanned(
                            &value,
                            "renamed wire names must not be empty",
                        ));
                    }
                    wire_name = Some(value.value());
                }
                "pattern" => {
                    if constraints.pattern.is_some() {
                        return Err(syn::Error::new_spanned(
                            &key,
                            "duplicate `pattern` constraint",
                        ));
                    }
                    let value: LitStr = input.parse()?;
                    if let Err(error) = regex::Regex::new(&value.value()) {
                        return Err(syn::Error::new_spanned(
                            &value,
                            format!("invalid regular expression: {error}"),
                        ));
                    }
                    constraints.pattern = Some(value.value());
                }
                "format" => {
                    let value: LitStr = input.parse()?;
                    if matches!(source, Source::Body) {
                        if body_format.is_some() {
                            return Err(syn::Error::new_spanned(&key, "duplicate body format"));
                        }
                        let format = value.value();
                        if !matches!(
                            format.as_str(),
                            "json"
                                | "urlencoded"
                                | "multipart"
                                | "xml"
                                | "yaml"
                                | "messagepack"
                                | "msgpack"
                        ) {
                            return Err(syn::Error::new_spanned(
                                &value,
                                "unsupported body format; expected json, urlencoded, multipart, xml, yaml, or messagepack",
                            ));
                        }
                        body_format = Some(format);
                        continue;
                    }
                    if constraints.format.is_some() {
                        return Err(syn::Error::new_spanned(
                            &key,
                            "duplicate `format` constraint",
                        ));
                    }
                    let format = value.value();
                    if !SUPPORTED_FORMATS.contains(&format.as_str()) {
                        return Err(syn::Error::new_spanned(
                            &value,
                            format!(
                                "unsupported format `{format}`; expected one of: {}",
                                SUPPORTED_FORMATS.join(", ")
                            ),
                        ));
                    }
                    constraints.format = Some(format);
                }
                other => {
                    return Err(syn::Error::new_spanned(
                        &key,
                        format!(
                            "unsupported input attribute `{other}`; expected min, max, min_len, max_len, pattern, format, in, rename, or validate"
                        ),
                    ));
                }
            }
        }

        Ok(Self {
            source,
            wire_name,
            body_format,
            constraints,
            validate_body,
        })
    }
}

struct FieldSpec<'a> {
    ident: &'a Ident,
    ty: &'a Type,
    name: String,
    source: Source,
    constraints: Constraints,
    body_format: Option<String>,
    validate_body: bool,
}

fn input_crate_override(attrs: &[Attribute]) -> syn::Result<Option<syn::Path>> {
    let mut path = None;
    for attr in attrs {
        if !attr.path().is_ident("input") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("crate") {
                if path.is_some() {
                    return Err(meta.error("duplicate `crate` override"));
                }
                let value: LitStr = meta.value()?.parse()?;
                path = Some(syn::parse_str::<syn::Path>(&value.value())?);
                Ok(())
            } else {
                Err(meta
                    .error("unsupported container input attribute; expected `crate = \"path\"`"))
            }
        })?;
    }
    Ok(path)
}

fn type_mentions_generic(ty: &Type, generics: &syn::Generics) -> bool {
    let params = generics
        .params
        .iter()
        .filter_map(|param| match param {
            syn::GenericParam::Type(param) => Some(param.ident.to_string()),
            _ => None,
        })
        .collect::<std::collections::HashSet<_>>();
    fn walk(tokens: TokenStream2, params: &std::collections::HashSet<String>) -> bool {
        tokens.into_iter().any(|token| match token {
            proc_macro2::TokenTree::Group(group) => walk(group.stream(), params),
            proc_macro2::TokenTree::Ident(ident) => params.contains(&ident.to_string()),
            _ => false,
        })
    }
    !params.is_empty() && walk(ty.to_token_stream(), &params)
}

fn expand(input: DeriveInput) -> syn::Result<TokenStream2> {
    let name = &input.ident;
    let crate_override = input_crate_override(&input.attrs)?;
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
        let args = field_source(field)?;
        let source = args.source;
        let constraints = args.constraints;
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
                    "scalar constraints apply only to path, query, header, and cookie fields",
                ));
            }
        } else if matches!(source, Source::File) {
            if !constraints.is_empty() {
                return Err(syn::Error::new_spanned(
                    field,
                    "scalar constraints apply only to path, query, header, and cookie fields",
                ));
            }
            if args.validate_body {
                return Err(syn::Error::new_spanned(
                    field,
                    "the `validate` flag applies only to a body field",
                ));
            }
        } else if args.validate_body {
            return Err(syn::Error::new_spanned(
                field,
                "the `validate` flag applies only to a body field",
            ));
        }

        let raw_name = ident.to_string();
        let raw_name = raw_name.strip_prefix("r#").unwrap_or(&raw_name);
        let name = args.wire_name.unwrap_or_else(|| raw_name.to_owned());
        if matches!(source, Source::Header | Source::Cookie | Source::File) && !is_token(&name) {
            return Err(syn::Error::new_spanned(
                field,
                format!(
                    "{} wire name `{name}` must be an ASCII HTTP token",
                    source.part()
                ),
            ));
        }
        specs.push(FieldSpec {
            ident,
            ty: &field.ty,
            name,
            source,
            constraints,
            body_format: args.body_format,
            validate_body: args.validate_body,
        });
    }

    let has_files = specs.iter().any(|spec| matches!(spec.source, Source::File));
    let body_format = if has_files {
        if let Some(spec) = specs
            .iter()
            .find(|spec| matches!(spec.source, Source::Body))
        {
            match spec.body_format.as_deref() {
                None | Some("multipart") => "multipart",
                Some(other) => {
                    return Err(syn::Error::new_spanned(
                        spec.ident,
                        format!(
                            "multipart file fields cannot be combined with a `{other}` body format"
                        ),
                    ));
                }
            }
        } else {
            "multipart"
        }
    } else {
        specs
            .iter()
            .find(|spec| matches!(spec.source, Source::Body))
            .and_then(|spec| spec.body_format.as_deref())
            .unwrap_or("json")
    };
    let body_format_tokens = match body_format {
        "urlencoded" => quote!(::keldstone::BodyFormat::UrlEncoded),
        "multipart" => quote!(::keldstone::BodyFormat::Multipart),
        "xml" => quote!(::keldstone::BodyFormat::Xml),
        "yaml" => quote!(::keldstone::BodyFormat::Yaml),
        "messagepack" | "msgpack" => quote!(::keldstone::BodyFormat::MessagePack),
        _ => quote!(::keldstone::BodyFormat::Json),
    };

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
    let header_names: Vec<&str> = specs
        .iter()
        .filter(|spec| matches!(spec.source, Source::Header))
        .map(|spec| spec.name.as_str())
        .collect();
    let cookie_names: Vec<&str> = specs
        .iter()
        .filter(|spec| matches!(spec.source, Source::Cookie))
        .map(|spec| spec.name.as_str())
        .collect();
    let file_names: Vec<&str> = specs
        .iter()
        .filter(|spec| matches!(spec.source, Source::File))
        .map(|spec| spec.name.as_str())
        .collect();
    let has_body = body_count == 1 || has_files;

    let schema_fields = |source: Source| {
        specs
            .iter()
            .filter(move |spec| spec.source == source)
            .map(|spec| {
                let ty = spec.ty;
                let field_name = spec.name.as_str();
                quote! {
                    ::keldstone::InputField {
                        name: ::std::string::String::from(#field_name),
                        optional: <#ty as ::keldstone::FromInput>::OPTIONAL,
                        repeated: <#ty as ::keldstone::FromInput>::REPEATED,
                        schema: ::keldstone::schema::document_for::<#ty>(),
                    }
                }
            })
            .collect::<Vec<_>>()
    };
    let path_schemas = schema_fields(Source::Path);
    let query_schemas = schema_fields(Source::Query);
    let header_schemas = schema_fields(Source::Header);
    let cookie_schemas = schema_fields(Source::Cookie);
    let file_schemas = specs
        .iter()
        .filter(|spec| matches!(spec.source, Source::File))
        .map(|spec| {
            let ty = spec.ty;
            let field_name = spec.name.as_str();
            quote! {
                ::keldstone::InputFile {
                    name: ::std::string::String::from(#field_name),
                    optional: <#ty as ::keldstone::FromFileInput>::OPTIONAL,
                    repeated: <#ty as ::keldstone::FromFileInput>::REPEATED,
                }
            }
        })
        .collect::<Vec<_>>();
    let body_schema = specs
        .iter()
        .find(|spec| matches!(spec.source, Source::Body))
        .map(|spec| {
            let ty = spec.ty;
            let field_name = spec.name.as_str();
            quote! {
                ::core::option::Option::Some(::keldstone::InputBody {
                    name: ::std::string::String::from(#field_name),
                    schema: ::keldstone::schema::document_for::<#ty>(),
                })
            }
        })
        .unwrap_or_else(|| quote! { ::core::option::Option::None });
    let constraint_metadata = specs
        .iter()
        .filter(|spec| !spec.constraints.is_empty())
        .map(|spec| {
            let part = match spec.source {
                Source::Path => quote!(::keldstone::InputPart::Path),
                Source::Query => quote!(::keldstone::InputPart::Query),
                Source::Header => quote!(::keldstone::InputPart::Header),
                Source::Cookie => quote!(::keldstone::InputPart::Cookie),
                Source::Body | Source::File => return quote! {},
            };
            let name = spec.name.as_str();
            let constraints = metadata_constraints(&spec.constraints);
            quote! {
                ::keldstone::InputFieldConstraints {
                    part: #part,
                    name: ::std::string::String::from(#name),
                    constraints: ::std::vec![#(#constraints),*],
                }
            }
        })
        .collect::<Vec<_>>();
    let security_metadata = specs
        .iter()
        .filter_map(|spec| {
            let (kind, optional) = auth_field_kind(spec.ty)?;
            let optional = quote!(#optional);
            match (kind, spec.source) {
                ("bearer", Source::Header) => Some(quote! {
                    ::keldstone::InputSecurity {
                        scheme: ::keldstone::InputSecurityScheme::Bearer,
                        optional: #optional,
                    }
                }),
                ("basic", Source::Header) => Some(quote! {
                    ::keldstone::InputSecurity {
                        scheme: ::keldstone::InputSecurityScheme::Basic,
                        optional: #optional,
                    }
                }),
                ("api_key", Source::Header | Source::Query | Source::Cookie) => {
                    let part = match spec.source {
                        Source::Header => quote!(::keldstone::InputPart::Header),
                        Source::Query => quote!(::keldstone::InputPart::Query),
                        Source::Cookie => quote!(::keldstone::InputPart::Cookie),
                        _ => unreachable!(),
                    };
                    let name = spec.name.as_str();
                    Some(quote! {
                        ::keldstone::InputSecurity {
                            scheme: ::keldstone::InputSecurityScheme::ApiKey {
                                part: #part,
                                name: ::std::string::String::from(#name),
                            },
                            optional: #optional,
                        }
                    })
                }
                _ => None,
            }
        })
        .collect::<Vec<_>>();

    let mut value_bindings = Vec::with_capacity(specs.len());
    let mut initializers = Vec::with_capacity(specs.len());
    for (index, spec) in specs.iter().enumerate() {
        let ident = spec.ident;
        let ty = spec.ty;
        let field_name = spec.name.as_str();
        let value_ident = format_ident!("__keldstone_value_{index}");
        let parsed = match spec.source {
            Source::Path => quote! {
                __keldstone_raw.parse_path::<#ty>(#field_name)
            },
            Source::Query => quote! {
                __keldstone_raw.parse_query::<#ty>(#field_name)
            },
            Source::Header => quote! {
                __keldstone_raw.parse_header::<#ty>(#field_name)
            },
            Source::Cookie => quote! {
                __keldstone_raw.parse_cookie::<#ty>(#field_name)
            },
            Source::Body => quote! {
                ::keldstone::form::parse_body::<#ty>(
                    &__keldstone_raw,
                    #body_format_tokens,
                )
            },
            Source::File => quote! {
                ::keldstone::form::parse_file::<#ty>(
                    &__keldstone_raw,
                    #field_name,
                )
            },
        };
        let checks = constraint_checks(spec, index);
        let success = if checks.is_empty() {
            quote! {
                ::core::option::Option::Some(value)
            }
        } else {
            quote! {
                {
                    let mut __keldstone_checked_value = ::core::option::Option::Some(value);
                    #(#checks)*
                    __keldstone_checked_value
                }
            }
        };
        value_bindings.push(quote! {
            let #value_ident: ::core::option::Option<#ty> = match #parsed {
                ::core::result::Result::Ok(value) => #success,
                ::core::result::Result::Err(issue) => {
                    __keldstone_errors.push(issue);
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
            let mut __keldstone_errors = ::std::vec::Vec::new();
            #(#value_bindings)*
            if !__keldstone_errors.is_empty() {
                return ::core::result::Result::Err(
                    ::keldstone::ValidationErrors::new(__keldstone_errors),
                );
            }
            ::core::result::Result::Ok(Self {
                #(#initializers),*
            })
        }
    };

    let mut generics = input.generics.clone();
    {
        let where_clause = generics.make_where_clause();
        for param in input.generics.params.iter() {
            if let syn::GenericParam::Type(param) = param {
                let ident = &param.ident;
                where_clause
                    .predicates
                    .push(syn::parse_quote!(#ident: ::core::marker::Send + 'static));
            }
        }
        for spec in &specs {
            if !type_mentions_generic(spec.ty, &input.generics) {
                continue;
            }
            let ty = spec.ty;
            let predicate: syn::WherePredicate = match spec.source {
                Source::Path | Source::Query | Source::Header | Source::Cookie => {
                    syn::parse_quote!(#ty: ::keldstone::FromInput + ::keldstone::JsonSchema)
                }
                Source::Body => {
                    syn::parse_quote!(
                        #ty: ::keldstone::__keldstone_serde::de::DeserializeOwned
                            + ::keldstone::JsonSchema
                    )
                }
                Source::File => syn::parse_quote!(#ty: ::keldstone::FromFileInput),
            };
            where_clause.predicates.push(predicate);
        }
    }
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();

    let tokens = quote! {
        impl #impl_generics ::keldstone::Input for #name #ty_generics #where_clause {
            const PATH_FIELDS: &'static [&'static str] = &[#(#path_names),*];
            const QUERY_FIELDS: &'static [&'static str] = &[#(#query_names),*];
            const HEADER_FIELDS: &'static [&'static str] = &[#(#header_names),*];
            const COOKIE_FIELDS: &'static [&'static str] = &[#(#cookie_names),*];
            const FILE_FIELDS: &'static [&'static str] = &[#(#file_names),*];
            const HAS_BODY: bool = #has_body;

            fn body_format() -> ::keldstone::BodyFormat {
                #body_format_tokens
            }

            fn contract() -> ::core::option::Option<::keldstone::InputContract> {
                ::core::option::Option::Some(::keldstone::InputContract {
                    path: ::std::vec![#(#path_schemas),*],
                    query: ::std::vec![#(#query_schemas),*],
                    body: #body_schema,
                    files: ::std::vec![#(#file_schemas),*],
                })
            }

            fn header_contract() -> ::std::vec::Vec<::keldstone::InputField> {
                ::std::vec![#(#header_schemas),*]
            }

            fn cookie_contract() -> ::std::vec::Vec<::keldstone::InputField> {
                ::std::vec![#(#cookie_schemas),*]
            }

            fn file_contract() -> ::std::vec::Vec<::keldstone::InputFile> {
                ::std::vec![#(#file_schemas),*]
            }

            fn constraint_metadata() -> ::std::vec::Vec<::keldstone::InputFieldConstraints> {
                ::std::vec![#(#constraint_metadata),*]
            }

            fn security_metadata() -> ::std::vec::Vec<::keldstone::InputSecurity> {
                ::std::vec![#(#security_metadata),*]
            }

            fn decode(
                __keldstone_raw: ::keldstone::RawInput<'_>,
            ) -> ::core::result::Result<Self, ::keldstone::ValidationErrors> {
                #decode_body
            }
        }
    };
    if let Some(path) = crate_override {
        let path = path.to_token_stream().to_string();
        let text = tokens.to_string().replace(":: keldstone", &path);
        text.parse::<TokenStream2>().map_err(|error| {
            syn::Error::new_spanned(name, format!("cannot render Input derive: {error}"))
        })
    } else {
        Ok(tokens)
    }
}

fn auth_field_kind(ty: &Type) -> Option<(&'static str, bool)> {
    let Type::Path(path) = ty else {
        return None;
    };
    let segment = path.path.segments.last()?;
    let name = segment.ident.to_string();
    if name == "Option" {
        let syn::PathArguments::AngleBracketed(arguments) = &segment.arguments else {
            return None;
        };
        let syn::GenericArgument::Type(inner) = arguments.args.first()? else {
            return None;
        };
        return auth_field_kind(inner).map(|(kind, _)| (kind, true));
    }
    match name.as_str() {
        "BearerToken" => Some(("bearer", false)),
        "BasicCredentials" => Some(("basic", false)),
        "ApiKey" => Some(("api_key", false)),
        _ => None,
    }
}

fn metadata_constraints(constraints: &Constraints) -> Vec<TokenStream2> {
    let mut metadata = Vec::new();
    if let Some(min) = &constraints.min {
        let bound = min.input_bound_tokens();
        metadata.push(quote! {
            ::keldstone::InputConstraint::Minimum(#bound)
        });
    }
    if let Some(max) = &constraints.max {
        let bound = max.input_bound_tokens();
        metadata.push(quote! {
            ::keldstone::InputConstraint::Maximum(#bound)
        });
    }
    if let Some(min_len) = constraints.min_len {
        let bound = Literal::usize_suffixed(min_len);
        metadata.push(quote! {
            ::keldstone::InputConstraint::MinLength(#bound)
        });
    }
    if let Some(max_len) = constraints.max_len {
        let bound = Literal::usize_suffixed(max_len);
        metadata.push(quote! {
            ::keldstone::InputConstraint::MaxLength(#bound)
        });
    }
    if let Some(pattern) = &constraints.pattern {
        metadata.push(quote! {
            ::keldstone::InputConstraint::Pattern(::std::string::String::from(#pattern))
        });
    }
    if let Some(format) = &constraints.format {
        metadata.push(quote! {
            ::keldstone::InputConstraint::Format(::std::string::String::from(#format))
        });
    }
    if let Some(one_of) = &constraints.one_of {
        metadata.push(quote! {
            ::keldstone::InputConstraint::In(::std::vec![
                #(::std::string::String::from(#one_of)),*
            ])
        });
    }
    metadata
}

fn constraint_checks(spec: &FieldSpec, index: usize) -> Vec<TokenStream2> {
    if spec.constraints.is_empty() && !spec.validate_body {
        return Vec::new();
    }
    let source = spec.source.part();
    let pointer = format!("#/{source}/{}", spec.name);
    let mut checks = Vec::new();

    if let Some(min) = &spec.constraints.min {
        let bound = min.input_bound_tokens();
        let message = format!("must be at least {}", min.message_value());
        checks.push(quote! {
            if let ::core::option::Option::Some(__keldstone_checked) = __keldstone_checked_value.as_ref() {
                if !::keldstone::NumericConstraint::check_min(__keldstone_checked, #bound) {
                    __keldstone_errors.push(::keldstone::ValidationIssue::new(
                        #pointer,
                        "minimum",
                        #message,
                    ));
                    __keldstone_checked_value = ::core::option::Option::None;
                }
            }
        });
    }
    if let Some(max) = &spec.constraints.max {
        let bound = max.input_bound_tokens();
        let message = format!("must be at most {}", max.message_value());
        checks.push(quote! {
            if let ::core::option::Option::Some(__keldstone_checked) = __keldstone_checked_value.as_ref() {
                if !::keldstone::NumericConstraint::check_max(__keldstone_checked, #bound) {
                    __keldstone_errors.push(::keldstone::ValidationIssue::new(
                        #pointer,
                        "maximum",
                        #message,
                    ));
                    __keldstone_checked_value = ::core::option::Option::None;
                }
            }
        });
    }
    if let Some(min_len) = spec.constraints.min_len {
        let bound = Literal::usize_suffixed(min_len);
        let message = format!("length must be at least {min_len}");
        checks.push(quote! {
            if let ::core::option::Option::Some(__keldstone_checked) = __keldstone_checked_value.as_ref() {
                if !::keldstone::LengthConstraint::check_min_len(__keldstone_checked, #bound) {
                    __keldstone_errors.push(::keldstone::ValidationIssue::new(
                        #pointer,
                        "min_length",
                        #message,
                    ));
                    __keldstone_checked_value = ::core::option::Option::None;
                }
            }
        });
    }
    if let Some(max_len) = spec.constraints.max_len {
        let bound = Literal::usize_suffixed(max_len);
        let message = format!("length must be at most {max_len}");
        checks.push(quote! {
            if let ::core::option::Option::Some(__keldstone_checked) = __keldstone_checked_value.as_ref() {
                if !::keldstone::LengthConstraint::check_max_len(__keldstone_checked, #bound) {
                    __keldstone_errors.push(::keldstone::ValidationIssue::new(
                        #pointer,
                        "max_length",
                        #message,
                    ));
                    __keldstone_checked_value = ::core::option::Option::None;
                }
            }
        });
    }

    if let Some(pattern) = &spec.constraints.pattern {
        let static_name = format_ident!("__KELDSTONE_PATTERN_{index}");
        let message = "does not match the required pattern";
        checks.push(quote! {
            if let ::core::option::Option::Some(__keldstone_checked) = __keldstone_checked_value.as_ref() {
                static #static_name: ::std::sync::OnceLock<::keldstone::validation::Regex> =
                    ::std::sync::OnceLock::new();
                let __keldstone_regex = #static_name.get_or_init(|| {
                    ::keldstone::validation::Regex::new(#pattern)
                        .expect("pattern was validated at compile time")
                });
                if !::keldstone::validation::PatternConstraint::check_pattern(
                    __keldstone_checked,
                    __keldstone_regex,
                ) {
                    __keldstone_errors.push(::keldstone::ValidationIssue::new(
                        #pointer,
                        "pattern",
                        #message,
                    ));
                    __keldstone_checked_value = ::core::option::Option::None;
                }
            }
        });
    }

    if let Some(format) = &spec.constraints.format {
        let message = match format.as_str() {
            "email" => "must be a valid email address",
            "uuid" => "must be a valid UUID",
            "ip" => "must be a valid IP address",
            "ipv4" => "must be a valid IPv4 address",
            "ipv6" => "must be a valid IPv6 address",
            _ => "has an invalid format",
        };
        checks.push(quote! {
            if let ::core::option::Option::Some(__keldstone_checked) = __keldstone_checked_value.as_ref() {
                if !::keldstone::validation::FormatConstraint::check_format(
                    __keldstone_checked,
                    #format,
                ) {
                    __keldstone_errors.push(::keldstone::ValidationIssue::new(
                        #pointer,
                        "format",
                        #message,
                    ));
                    __keldstone_checked_value = ::core::option::Option::None;
                }
            }
        });
    }

    if let Some(one_of) = &spec.constraints.one_of {
        let message = format!("must be one of: {}", one_of.join(", "));
        checks.push(quote! {
            if let ::core::option::Option::Some(__keldstone_checked) = __keldstone_checked_value.as_ref() {
                if !::keldstone::ValueInConstraint::check_in(
                    __keldstone_checked,
                    &[#(#one_of),*],
                ) {
                    __keldstone_errors.push(::keldstone::ValidationIssue::new(
                        #pointer,
                        "enum",
                        #message,
                    ));
                    __keldstone_checked_value = ::core::option::Option::None;
                }
            }
        });
    }

    if spec.validate_body {
        checks.push(quote! {
            if let ::core::option::Option::Some(__keldstone_checked) = __keldstone_checked_value.as_ref() {
                if let ::core::result::Result::Err(__keldstone_issues) =
                    ::keldstone::validation::validate_body(__keldstone_checked)
                {
                    __keldstone_errors.extend(__keldstone_issues);
                    __keldstone_checked_value = ::core::option::Option::None;
                }
            }
        });
    }

    checks
}

fn field_source(field: &syn::Field) -> syn::Result<InputArgs> {
    let mut combined: Option<InputArgs> = None;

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
                "use #[input(path)], #[input(query)], #[input(header)], #[input(cookie)], #[input(body)], or #[input(file)]",
            ));
        }
        let args: InputArgs = attribute.parse_args()?;
        combined = Some(args);
    }

    combined.ok_or_else(|| {
        syn::Error::new_spanned(
            field,
            "each Input field needs #[input(path)], #[input(query)], #[input(header)], #[input(cookie)], #[input(body)], or #[input(file)]",
        )
    })
}

fn source_from_ident(source: &Ident) -> syn::Result<Source> {
    match source.to_string().as_str() {
        "path" => Ok(Source::Path),
        "query" => Ok(Source::Query),
        "header" => Ok(Source::Header),
        "cookie" => Ok(Source::Cookie),
        "body" => Ok(Source::Body),
        "file" => Ok(Source::File),
        _ => Err(syn::Error::new_spanned(
            source,
            "input source must be path, query, header, cookie, body, or file",
        )),
    }
}

fn is_token(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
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

#[derive(Default)]
struct ApiErrorAttrs {
    status: Option<u16>,
    title: Option<String>,
    type_uri: Option<String>,
    description: Option<String>,
    detail: Option<String>,
}

impl ApiErrorAttrs {
    fn parse(attributes: &[Attribute]) -> syn::Result<Self> {
        let mut parsed = Self::default();
        for attribute in attributes {
            if !attribute.path().is_ident("api_error") {
                continue;
            }
            attribute.parse_nested_meta(|meta| {
                let Some(name) = meta.path.get_ident() else {
                    return Err(meta.error("expected an `api_error` option name"));
                };
                match name.to_string().as_str() {
                    "status" => {
                        let value: LitInt = meta.value()?.parse()?;
                        parsed.status = Some(value.base10_parse::<u16>()?);
                    }
                    "title" => {
                        let value: LitStr = meta.value()?.parse()?;
                        parsed.title = Some(value.value());
                    }
                    "type_uri" => {
                        let value: LitStr = meta.value()?.parse()?;
                        parsed.type_uri = Some(value.value());
                    }
                    "description" => {
                        let value: LitStr = meta.value()?.parse()?;
                        parsed.description = Some(value.value());
                    }
                    "detail" => {
                        let value: LitStr = meta.value()?.parse()?;
                        parsed.detail = Some(value.value());
                    }
                    other => {
                        return Err(meta.error(format!(
                            "unsupported `api_error` option `{other}`; expected status, title, type_uri, description, or detail"
                        )));
                    }
                }
                Ok(())
            })?;
        }
        Ok(parsed)
    }

    fn require_status_title(&self) -> syn::Result<(u16, LitStr, LitStr)> {
        let status = self.status.ok_or_else(|| {
            syn::Error::new(
                proc_macro2::Span::call_site(),
                "api_error requires `status = <u16>`",
            )
        })?;
        let title = self.title.as_ref().ok_or_else(|| {
            syn::Error::new(
                proc_macro2::Span::call_site(),
                "api_error requires `title = \"...\"`",
            )
        })?;
        Ok((
            status,
            LitStr::new(title, proc_macro2::Span::call_site()),
            LitStr::new(
                self.type_uri.as_deref().unwrap_or("about:blank"),
                proc_macro2::Span::call_site(),
            ),
        ))
    }

    fn response_tokens(&self, status: u16, title: &LitStr, type_uri: &LitStr) -> TokenStream2 {
        let description = match &self.description {
            Some(description) => {
                let description = LitStr::new(description, proc_macro2::Span::call_site());
                quote! { Some(#description) }
            }
            None => quote! { None },
        };
        quote! {
            ::keldstone::ErrorResponse {
                status: #status,
                type_uri: #type_uri,
                title: #title,
                description: #description,
            }
        }
    }

    fn response_impl_tokens(&self, status: u16, title: &LitStr, type_uri: &LitStr) -> TokenStream2 {
        let detail = match &self.detail {
            Some(detail) => {
                let detail = LitStr::new(detail, proc_macro2::Span::call_site());
                quote! { .with_detail(#detail) }
            }
            None => quote! {},
        };
        quote! {
            {
                let problem = ::keldstone::ProblemDetails::new(
                    ::keldstone::http::StatusCode::from_u16(#status)
                        .unwrap_or(::keldstone::http::StatusCode::INTERNAL_SERVER_ERROR),
                    #title,
                )
                .with_type(#type_uri)
                #detail;
                ::keldstone::IntoResponse::into_response(problem)
            }
        }
    }
}

/// Derive a static error-response contract and `IntoResponse`.
///
/// Error types must be unit structs or enums with unit variants. Decorate each
/// value with `#[api_error(status = 404, title = "...", type_uri = "...")]`;
/// `description` and `detail` are optional.
///
/// Dynamic error details and responses can implement `ApiError` and
/// `IntoResponse` manually instead.
#[proc_macro_derive(ApiError, attributes(api_error))]
pub fn derive_api_error(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand_api_error(input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn expand_api_error(input: DeriveInput) -> syn::Result<TokenStream2> {
    if !input.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(
            &input.generics,
            "ApiError cannot be derived for generic types; implement ApiError manually",
        ));
    }
    let name = &input.ident;
    let (responses, body) = match &input.data {
        Data::Enum(data) => {
            let mut responses = Vec::new();
            let mut arms = Vec::new();
            for variant in &data.variants {
                if !matches!(variant.fields, Fields::Unit) {
                    return Err(syn::Error::new_spanned(
                        &variant.fields,
                        "ApiError derive supports unit variants only; implement ApiError and IntoResponse manually for data-carrying errors",
                    ));
                }
                let attrs = ApiErrorAttrs::parse(&variant.attrs)?;
                let (status, title, type_uri) = attrs
                    .require_status_title()
                    .map_err(|error| syn::Error::new_spanned(variant, error.to_string()))?;
                responses.push(attrs.response_tokens(status, &title, &type_uri));
                let arm = attrs.response_impl_tokens(status, &title, &type_uri);
                let variant_name = &variant.ident;
                arms.push(quote! { Self::#variant_name => #arm });
            }
            if arms.is_empty() {
                return Err(syn::Error::new_spanned(
                    input,
                    "ApiError derive requires at least one error variant",
                ));
            }
            (responses, quote! { match self { #(#arms,)* } })
        }
        Data::Struct(data) => {
            if !matches!(data.fields, Fields::Unit) {
                return Err(syn::Error::new_spanned(
                    &data.fields,
                    "ApiError derive supports unit structs only; implement ApiError and IntoResponse manually for data-carrying errors",
                ));
            }
            let attrs = ApiErrorAttrs::parse(&input.attrs)?;
            let (status, title, type_uri) = attrs.require_status_title()?;
            let response = attrs.response_tokens(status, &title, &type_uri);
            let body = attrs.response_impl_tokens(status, &title, &type_uri);
            (vec![response], body)
        }
        Data::Union(_) => {
            return Err(syn::Error::new_spanned(
                input,
                "ApiError cannot be derived for unions",
            ));
        }
    };

    Ok(quote! {
        impl ::keldstone::ApiError for #name {
            const RESPONSES: &'static [::keldstone::ErrorResponse] = &[
                #(#responses,)*
            ];
        }

        impl ::keldstone::IntoResponse for #name {
            fn into_response(self) -> ::keldstone::Response {
                #body
            }
        }
    })
}
