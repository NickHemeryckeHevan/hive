//! `#[derive(Schema)]`: describes a type and writes its checks.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::punctuated::Punctuated;
use syn::{
    Attribute, Data, DeriveInput, Expr, ExprLit, Field, Fields, GenericParam, Lit, LitInt, LitStr,
    Path, Token, parse_quote,
};

pub fn expand(input: DeriveInput) -> syn::Result<TokenStream> {
    let ident = &input.ident;
    let container = Serde::of(&input.attrs)?;
    let text = doc_text(&input.attrs);

    let (schema, checks) = match &input.data {
        Data::Struct(data) => {
            let access = |field: &Access| match field {
                Access::Name(name) => quote!(&self.#name),
                Access::First => quote!(&self.0),
            };
            let made = fields(&data.fields, &container, &text, &access)?;
            (made.schema, made.checks)
        }
        Data::Enum(data) => enumeration(data, &container, &text)?,
        Data::Union(_) => {
            return Err(syn::Error::new_spanned(
                ident,
                "Schema works on structs and enums",
            ));
        }
    };
    let own_check = whole_check(&input.attrs)?.map(|path| quote!(#path(self, problems);));

    let mut generics = input.generics.clone();
    for param in &mut generics.params {
        if let GenericParam::Type(ty) = param {
            ty.bounds.push(parse_quote!(hive_core::Schema));
        }
    }
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();

    // Lets `Json<T>` find the checks. A generic type has no one type to register; the route
    // macros take care of those.
    let register = generics.params.is_empty().then(|| {
        quote! {
            hive_core::inventory::submit! {
                hive_core::schema::AutoSchema(hive_core::schema::SchemaRef::of::<#ident>())
            }
            hive_core::inventory::submit! {
                hive_core::schema::AutoSchema(
                    hive_core::schema::SchemaRef::of::<::std::vec::Vec<#ident>>()
                )
            }
            hive_core::inventory::submit! {
                hive_core::schema::AutoSchema(
                    hive_core::schema::SchemaRef::of::<::core::option::Option<#ident>>()
                )
            }
        }
    });

    Ok(quote! {
        const _: () = {
            use hive_core::schema::rules as __rules;

            impl #impl_generics hive_core::Schema for #ident #ty_generics #where_clause {
                fn schema(types: &mut hive_core::Types) -> hive_core::schema::Value {
                    types.named::<Self>(|types| #schema)
                }

                #[allow(unused_variables)]
                fn check(&self, problems: &mut hive_core::Problems) {
                    #checks
                    #own_check
                }
            }
            #register
        };
    })
}

enum Access {
    Name(syn::Ident),
    First,
}

struct Made {
    schema: TokenStream,
    checks: TokenStream,
}

/// The fields of a struct, or of one variant of an enum.
fn fields(
    fields: &Fields,
    container: &Serde,
    text: &str,
    access: &dyn Fn(&Access) -> TokenStream,
) -> syn::Result<Made> {
    let named = match fields {
        Fields::Named(named) => &named.named,
        Fields::Unnamed(one) if one.unnamed.len() == 1 => {
            // `struct Email(String)` is just its content, as for serde.
            let field = &one.unnamed[0];
            let (ty, rules) = (&field.ty, Rules::of(field)?);
            let (words, value) = (rules.words(ty), access(&Access::First));
            let checks = rules.checks(&value);
            return Ok(Made {
                schema: quote!({
                    let mut schema = <#ty as hive_core::Schema>::schema(types);
                    let extra: &[(&str, hive_core::schema::Value)] = &[#(#words),*];
                    for (word, value) in extra {
                        schema[*word] = value.clone();
                    }
                    __rules::described(schema, #text)
                }),
                checks: quote! {
                    <#ty as hive_core::Schema>::check(#value, problems);
                    #checks
                },
            });
        }
        Fields::Unnamed(many) => {
            return Err(syn::Error::new_spanned(
                many,
                "Schema needs named fields, or a single one without a name",
            ));
        }
        Fields::Unit => {
            return Ok(Made {
                schema: quote!(__rules::described(<() as hive_core::Schema>::schema(types), #text)),
                checks: quote!(),
            });
        }
    };

    let mut described = Vec::new();
    let mut checks = Vec::new();
    for field in named {
        let serde = Serde::of(&field.attrs)?;
        if serde.skip {
            continue;
        }
        let ident = field.ident.clone().expect("a named field");
        let ty = &field.ty;
        let rules = Rules::of(field)?;
        let value = access(&Access::Name(ident.clone()));
        let own = rules.checks(&value);
        let inner = quote!(<#ty as hive_core::Schema>::check(#value, problems););

        if serde.flatten {
            described.push(quote!(object.flatten(<#ty as hive_core::Schema>::schema(types));));
            checks.push(quote!(#inner #own));
            continue;
        }
        let plain = ident.to_string();
        let plain = plain.trim_start_matches("r#");
        let name = serde
            .rename
            .unwrap_or_else(|| container.rename_field(plain));
        let required = !(serde.default || container.default || is_option(ty));
        let text = doc_text(&field.attrs);
        let words = rules.words(ty);
        described.push(quote! {
            let schema = <#ty as hive_core::Schema>::schema(types);
            object.field(#name, #required, #text, schema, &[#(#words),*]);
        });
        checks.push(quote!(problems.field(#name, |problems| { #inner #own });));
    }
    Ok(Made {
        schema: quote!({
            let mut object = __rules::Object::new();
            #(#described)*
            object.done(#text)
        }),
        checks: quote!(#(#checks)*),
    })
}

fn enumeration(
    data: &syn::DataEnum,
    container: &Serde,
    text: &str,
) -> syn::Result<(TokenStream, TokenStream)> {
    let mut schemas = Vec::new();
    let mut names = Vec::new();
    let mut arms = Vec::new();
    let only_names = data.variants.iter().all(|v| v.fields.is_empty())
        && container.tag.is_none()
        && !container.untagged;

    for variant in &data.variants {
        let serde = Serde::of(&variant.attrs)?;
        if serde.skip {
            continue;
        }
        let ident = &variant.ident;
        let name = serde
            .rename
            .clone()
            .unwrap_or_else(|| container.rename_variant(&ident.to_string()));
        names.push(name.clone());
        if only_names {
            continue;
        }

        let inside = Serde {
            rename_all: serde
                .rename_all
                .clone()
                .or(container.rename_all_fields.clone()),
            ..Serde::default()
        };
        let access = |field: &Access| match field {
            Access::Name(name) => {
                let local = format_ident!("__f_{}", name);
                quote!(#local)
            }
            Access::First => quote!(__first),
        };
        let text = doc_text(&variant.attrs);
        let made = fields(&variant.fields, &inside, &text, &access)?;
        // In brackets, or `json!` would read the braces of a block as an object.
        let content = made.schema;
        let content = quote!((#content));
        let empty = variant.fields.is_empty();

        let value = quote!(hive_core::schema::json);
        schemas.push(match (&container.tag, &container.content) {
            _ if container.untagged => content,
            (None, _) if empty => quote!(#value!({ "const": #name })),
            (None, _) => quote! {
                #value!({
                    "type": "object",
                    "properties": { #name: #content },
                    "required": [#name],
                })
            },
            (Some(tag), _) if empty => quote! {
                #value!({
                    "type": "object",
                    "properties": { #tag: { "const": #name } },
                    "required": [#tag],
                })
            },
            (Some(tag), Some(key)) => quote! {
                #value!({
                    "type": "object",
                    "properties": { #tag: { "const": #name }, #key: #content },
                    "required": [#tag, #key],
                })
            },
            (Some(tag), None) => quote! {
                #value!({
                    "allOf": [
                        {
                            "type": "object",
                            "properties": { #tag: { "const": #name } },
                            "required": [#tag],
                        },
                        #content,
                    ],
                })
            },
        });

        let checks = made.checks;
        arms.push(match &variant.fields {
            Fields::Named(named) => {
                let binds = named.named.iter().map(|f| {
                    let name = f.ident.as_ref().expect("a named field");
                    let local = format_ident!("__f_{}", name);
                    quote!(#name: #local)
                });
                quote! {
                    #[allow(unused_variables)]
                    Self::#ident { #(#binds),* } => { #checks }
                }
            }
            Fields::Unnamed(_) => quote!(Self::#ident(__first) => { #checks }),
            Fields::Unit => quote!(Self::#ident => {}),
        });
    }

    let schema = if only_names {
        quote!(hive_core::schema::json!({ "type": "string", "enum": [#(#names),*] }))
    } else {
        quote!(hive_core::schema::json!({ "oneOf": [#(#schemas),*] }))
    };
    let checks = if only_names {
        quote!()
    } else {
        quote!(match self { #(#arms)* #[allow(unreachable_patterns)] _ => {} })
    };
    Ok((quote!(__rules::described(#schema, #text)), checks))
}

// ---------------------------------------------------------------------------------------------
// `#[check(...)]`

#[derive(Default)]
struct Rules {
    min: Option<f64>,
    max: Option<f64>,
    min_length: Option<usize>,
    max_length: Option<usize>,
    email: bool,
    url: bool,
    not_blank: bool,
    one_of: Vec<String>,
    with: Option<Path>,
    message: Option<String>,
}

const KNOWN: &str = "expected `min`, `max`, `min_length`, `max_length`, `email`, `url`, \
                     `not_blank`, `one_of(...)`, `with` or `message`";

impl Rules {
    fn of(field: &Field) -> syn::Result<Self> {
        let mut rules = Rules::default();
        for attr in field.attrs.iter().filter(|a| a.path().is_ident("check")) {
            attr.parse_nested_meta(|meta| {
                let Some(name) = meta.path.get_ident().map(|i| i.to_string()) else {
                    return Err(meta.error(KNOWN));
                };
                match name.as_str() {
                    "email" => rules.email = true,
                    "url" => rules.url = true,
                    "not_blank" => rules.not_blank = true,
                    "min" => rules.min = Some(number(&meta.value()?.parse()?)?),
                    "max" => rules.max = Some(number(&meta.value()?.parse()?)?),
                    "min_length" => {
                        rules.min_length = Some(meta.value()?.parse::<LitInt>()?.base10_parse()?);
                    }
                    "max_length" => {
                        rules.max_length = Some(meta.value()?.parse::<LitInt>()?.base10_parse()?);
                    }
                    "one_of" => {
                        let inside;
                        syn::parenthesized!(inside in meta.input);
                        let all = Punctuated::<LitStr, Token![,]>::parse_terminated(&inside)?;
                        rules.one_of = all.iter().map(LitStr::value).collect();
                    }
                    "with" => rules.with = Some(meta.value()?.parse()?),
                    "message" => rules.message = Some(meta.value()?.parse::<LitStr>()?.value()),
                    _ => return Err(meta.error(KNOWN)),
                }
                Ok(())
            })?;
        }
        Ok(rules)
    }

    /// What the rules add to the JSON Schema.
    fn words(&self, ty: &syn::Type) -> Vec<TokenStream> {
        let json = quote!(hive_core::schema::json);
        let mut words = Vec::new();
        if let Some(n) = self.min {
            words.push(quote!(("minimum", hive_core::schema::number(#n))));
        }
        if let Some(n) = self.max {
            words.push(quote!(("maximum", hive_core::schema::number(#n))));
        }
        if let Some(n) = self.min_length {
            words.push(quote!((__rules::length_words::<#ty>()[1], #json!(#n))));
        }
        if let Some(n) = self.max_length {
            words.push(quote!((__rules::length_words::<#ty>()[2], #json!(#n))));
        }
        if self.not_blank {
            words.push(quote!(("minLength", #json!(1))));
        }
        if self.email {
            words.push(quote!(("format", #json!("email"))));
        }
        if self.url {
            words.push(quote!(("format", #json!("uri"))));
        }
        if !self.one_of.is_empty() {
            let all = &self.one_of;
            words.push(quote!(("enum", #json!([#(#all),*]))));
        }
        words
    }

    fn checks(&self, value: &TokenStream) -> TokenStream {
        let own = match &self.message {
            Some(text) => quote!(::core::option::Option::Some(#text)),
            None => quote!(::core::option::Option::None),
        };
        let mut calls = Vec::new();
        let mut call = |rule: TokenStream, args: TokenStream| {
            calls.push(quote!(__rules::#rule(#value, #args #own, problems);));
        };
        if self.not_blank {
            call(quote!(not_blank), quote!());
        }
        if let Some(n) = self.min_length {
            call(quote!(min_length), quote!(#n,));
        }
        if let Some(n) = self.max_length {
            call(quote!(max_length), quote!(#n,));
        }
        if let Some(n) = self.min {
            call(quote!(min), quote!(#n,));
        }
        if let Some(n) = self.max {
            call(quote!(max), quote!(#n,));
        }
        if self.email {
            call(quote!(email), quote!());
        }
        if self.url {
            call(quote!(url), quote!());
        }
        if !self.one_of.is_empty() {
            let all = &self.one_of;
            call(quote!(one_of), quote!(&[#(#all),*],));
        }
        if let Some(path) = &self.with {
            calls.push(quote!(__rules::with(#path(#value), #own, problems);));
        }
        quote!(#(#calls)*)
    }
}

/// `5`, `-5`, `0.5`
fn number(value: &Expr) -> syn::Result<f64> {
    match value {
        Expr::Lit(ExprLit {
            lit: Lit::Int(n), ..
        }) => n.base10_parse(),
        Expr::Lit(ExprLit {
            lit: Lit::Float(n), ..
        }) => n.base10_parse(),
        Expr::Unary(syn::ExprUnary {
            op: syn::UnOp::Neg(_),
            expr,
            ..
        }) => number(expr).map(|n| -n),
        other => Err(syn::Error::new_spanned(other, "expected a number")),
    }
}

/// `#[check(with = function)]` on the type itself, for rules about several fields.
fn whole_check(attrs: &[Attribute]) -> syn::Result<Option<Path>> {
    let mut found = None;
    for attr in attrs.iter().filter(|a| a.path().is_ident("check")) {
        attr.parse_nested_meta(|meta| {
            if !meta.path.is_ident("with") {
                return Err(meta.error("on a type only `with = function` is possible"));
            }
            found = Some(meta.value()?.parse()?);
            Ok(())
        })?;
    }
    Ok(found)
}

// ---------------------------------------------------------------------------------------------
// What serde does with the type

#[derive(Default)]
struct Serde {
    rename: Option<String>,
    rename_all: Option<String>,
    rename_all_fields: Option<String>,
    tag: Option<String>,
    content: Option<String>,
    untagged: bool,
    default: bool,
    skip: bool,
    flatten: bool,
}

impl Serde {
    fn of(attrs: &[Attribute]) -> syn::Result<Self> {
        let mut out = Serde::default();
        for attr in attrs.iter().filter(|a| a.path().is_ident("serde")) {
            attr.parse_nested_meta(|meta| {
                let name = meta.path.get_ident().map(|i| i.to_string());
                let name = name.unwrap_or_default();
                let mut value = None;
                if meta.input.peek(Token![=]) {
                    let expr: Expr = meta.value()?.parse()?;
                    if let Expr::Lit(ExprLit {
                        lit: Lit::Str(s), ..
                    }) = expr
                    {
                        value = Some(s.value());
                    }
                } else if meta.input.peek(syn::token::Paren) {
                    // `rename(serialize = "a", deserialize = "b")`: what comes in counts here.
                    meta.parse_nested_meta(|inner| {
                        let text = inner.value()?.parse::<LitStr>()?.value();
                        if value.is_none() || inner.path.is_ident("deserialize") {
                            value = Some(text);
                        }
                        Ok(())
                    })?;
                }
                match name.as_str() {
                    "rename" => out.rename = value,
                    "rename_all" => out.rename_all = value,
                    "rename_all_fields" => out.rename_all_fields = value,
                    "tag" => out.tag = value,
                    "content" => out.content = value,
                    "untagged" => out.untagged = true,
                    "default" => out.default = true,
                    "skip" => out.skip = true,
                    "flatten" => out.flatten = true,
                    _ => {}
                }
                Ok(())
            })?;
        }
        Ok(out)
    }

    fn rename_field(&self, name: &str) -> String {
        match self.rename_all.as_deref() {
            Some(style) => restyle(name.split('_').filter(|w| !w.is_empty()), style)
                .unwrap_or_else(|| name.to_string()),
            None => name.to_string(),
        }
    }

    fn rename_variant(&self, name: &str) -> String {
        let Some(style) = self.rename_all.as_deref() else {
            return name.to_string();
        };
        let mut words: Vec<String> = Vec::new();
        for c in name.chars() {
            if c.is_uppercase() || words.is_empty() {
                words.push(String::new());
            }
            if let Some(word) = words.last_mut() {
                word.extend(c.to_lowercase());
            }
        }
        restyle(words.iter().map(String::as_str), style).unwrap_or_else(|| name.to_string())
    }
}

fn restyle<'a>(words: impl Iterator<Item = &'a str>, style: &str) -> Option<String> {
    let words: Vec<&str> = words.collect();
    let upper = |word: &str| {
        let mut chars = word.chars();
        let first = chars.next().map(|c| c.to_ascii_uppercase());
        first.into_iter().chain(chars).collect::<String>()
    };
    let pascal: String = words.iter().map(|w| upper(w)).collect();
    Some(match style {
        "lowercase" => words.concat(),
        "UPPERCASE" => words.concat().to_ascii_uppercase(),
        "PascalCase" => pascal,
        "camelCase" => {
            let mut chars = pascal.chars();
            let first = chars.next().map(|c| c.to_ascii_lowercase());
            first.into_iter().chain(chars).collect()
        }
        "snake_case" => words.join("_"),
        "SCREAMING_SNAKE_CASE" => words.join("_").to_ascii_uppercase(),
        "kebab-case" => words.join("-"),
        "SCREAMING-KEBAB-CASE" => words.join("-").to_ascii_uppercase(),
        _ => return None,
    })
}

fn is_option(ty: &syn::Type) -> bool {
    matches!(ty, syn::Type::Path(tp)
        if tp.path.segments.last().is_some_and(|seg| seg.ident == "Option"))
}

/// The doc comment above something, without the space each line starts with.
pub fn doc_text(attrs: &[Attribute]) -> String {
    let lines: Vec<String> = attrs
        .iter()
        .filter(|a| a.path().is_ident("doc"))
        .filter_map(|a| match &a.meta.require_name_value().ok()?.value {
            Expr::Lit(ExprLit {
                lit: Lit::Str(s), ..
            }) => Some(s.value()),
            _ => None,
        })
        .map(|line| {
            line.strip_prefix(' ')
                .unwrap_or(&line)
                .trim_end()
                .to_string()
        })
        .collect();
    lines.join("\n").trim().to_string()
}
