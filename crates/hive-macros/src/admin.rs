//! `#[derive(AdminModel)]`.

use proc_macro2::TokenStream;
use quote::quote;
use syn::punctuated::Punctuated;
use syn::{Data, DeriveInput, Fields, GenericArgument, LitStr, PathArguments, Token, Type};

#[derive(Default)]
struct FieldOptions {
    id: bool,
    manual: bool,
    title: bool,
    long: bool,
    optional: bool,
    readonly: bool,
    hidden: bool,
    date: bool,
    datetime: bool,
    label: Option<String>,
    help: Option<String>,
    choices: Vec<String>,
}

pub fn expand(input: DeriveInput) -> syn::Result<TokenStream> {
    let Data::Struct(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "AdminModel only works on structs",
        ));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "AdminModel needs a struct with named fields",
        ));
    };

    let mut name = words(&input.ident.to_string());
    let mut plural = None;
    let mut readonly = false;
    let mut look = TokenStream::new();
    let mut waiting: Option<LitStr> = None;
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("admin")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("name") {
                name = meta.value()?.parse::<LitStr>()?.value();
            } else if meta.path.is_ident("plural") {
                plural = Some(meta.value()?.parse::<LitStr>()?.value());
            } else if meta.path.is_ident("readonly") {
                readonly = true;
            } else if meta.path.is_ident("no_add") {
                look.extend(quote!(.no_add()));
            } else if meta.path.is_ident("icon") {
                let icon = meta.value()?.parse::<LitStr>()?;
                look.extend(quote!(.icon(#icon)));
            } else if meta.path.is_ident("group") {
                let group = meta.value()?.parse::<LitStr>()?;
                look.extend(quote!(.group(#group)));
            } else if meta.path.is_ident("waiting") {
                let pair;
                syn::parenthesized!(pair in meta.input);
                let field = pair.parse::<LitStr>()?;
                pair.parse::<Token![,]>()?;
                let value = pair.parse::<LitStr>()?;
                look.extend(quote!(.waiting(#field, #value)));
                waiting = Some(field);
            } else {
                return Err(meta.error(
                    "expected `name`, `plural`, `readonly`, `no_add`, `icon`, `group` or \
                     `waiting(\"field\", \"value\")`",
                ));
            }
            Ok(())
        })?;
    }
    let plural = plural.unwrap_or_else(|| plural_of(&name));
    let rename_all = serde_text(&input.attrs, "rename_all")?;

    let mut parsed = Vec::new();
    for field in &fields.named {
        if serde_flag(&field.attrs, "flatten")? {
            return Err(syn::Error::new_spanned(
                field,
                "AdminModel can't show #[serde(flatten)] fields",
            ));
        }
        if serde_flag(&field.attrs, "skip")? {
            continue;
        }
        let options = field_options(field)?;
        parsed.push((field, options));
    }

    if let Some(field) = &waiting
        && !parsed
            .iter()
            .any(|(f, _)| f.ident.as_ref().is_some_and(|i| *i == field.value()))
    {
        return Err(syn::Error::new_spanned(
            field,
            "`waiting` needs the name of a field of this struct",
        ));
    }

    // Without #[admin(id)] the field named `id` is it.
    let marked = parsed.iter().filter(|(_, o)| o.id).count();
    if marked == 0
        && let Some((_, options)) = parsed
            .iter_mut()
            .find(|(f, _)| f.ident.as_ref().is_some_and(|i| i == "id"))
    {
        options.id = true;
    }
    if parsed.iter().filter(|(_, o)| o.id).count() != 1 {
        return Err(syn::Error::new_spanned(
            &input.ident,
            "AdminModel needs one id: a field named `id`, or one with #[admin(id)]",
        ));
    }

    let mut out = Vec::new();
    for (field, o) in parsed {
        let ident = field.ident.as_ref().expect("named field").to_string();
        let ident = ident.trim_start_matches("r#").to_string();
        let key = match serde_text(&field.attrs, "rename")? {
            Some(key) => key,
            None => rename(&ident, rename_all.as_deref()),
        };
        let (inner, is_option) = unwrap_option(&field.ty);
        let kind = if !o.choices.is_empty() {
            let choices = &o.choices;
            quote!(Choice(vec![#(#choices.to_string()),*]))
        } else if o.long {
            quote!(LongText)
        } else if o.date {
            quote!(Date)
        } else if o.datetime {
            quote!(DateTime)
        } else {
            kind_of(inner)
        };
        let label = o.label.unwrap_or_else(|| words(&ident));
        let help = o.help.unwrap_or_default();
        let (id, manual, title, readonly, hidden) = (o.id, o.manual, o.title, o.readonly, o.hidden);
        let optional = o.optional || is_option;
        out.push(quote! {
            hive_admin::Field {
                name: #ident.to_string(),
                key: #key.to_string(),
                label: #label.to_string(),
                help: #help.to_string(),
                kind: hive_admin::Kind::#kind,
                id: #id,
                manual: #manual,
                title: #title,
                optional: #optional,
                nullable: #is_option,
                readonly: #readonly,
                hidden: #hidden,
            }
        });
    }

    let look = (!look.is_empty()).then(|| {
        quote! {
            fn look() -> hive_admin::Look {
                hive_admin::Look::default() #look
            }
        }
    });
    let ident = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    Ok(quote! {
        impl #impl_generics hive_admin::AdminModel for #ident #ty_generics #where_clause {
            fn meta() -> hive_admin::ModelMeta {
                hive_admin::ModelMeta {
                    name: #name.to_string(),
                    plural: #plural.to_string(),
                    readonly: #readonly,
                    fields: vec![#(#out),*],
                }
            }
            #look
        }
    })
}

fn field_options(field: &syn::Field) -> syn::Result<FieldOptions> {
    let mut o = FieldOptions::default();
    for attr in field.attrs.iter().filter(|a| a.path().is_ident("admin")) {
        attr.parse_nested_meta(|meta| {
            let word = meta
                .path
                .get_ident()
                .map(|i| i.to_string())
                .unwrap_or_default();
            match word.as_str() {
                "id" => o.id = true,
                "manual" => o.manual = true,
                "title" => o.title = true,
                "long" => o.long = true,
                "optional" => o.optional = true,
                "readonly" => o.readonly = true,
                "hidden" => o.hidden = true,
                "date" => o.date = true,
                "datetime" => o.datetime = true,
                "label" => o.label = Some(meta.value()?.parse::<LitStr>()?.value()),
                "help" => o.help = Some(meta.value()?.parse::<LitStr>()?.value()),
                "choices" => {
                    let list;
                    syn::parenthesized!(list in meta.input);
                    o.choices = Punctuated::<LitStr, Token![,]>::parse_terminated(&list)?
                        .iter()
                        .map(LitStr::value)
                        .collect();
                }
                _ => {
                    return Err(meta.error(
                        "expected `id`, `manual`, `title`, `label`, `help`, `long`, `optional`, \
                         `readonly`, `hidden`, `date`, `datetime` or `choices(\"a\", \"b\")`",
                    ));
                }
            }
            Ok(())
        })?;
    }
    if o.manual && !o.id {
        return Err(syn::Error::new_spanned(
            field,
            "`manual` goes with `id`: #[admin(id, manual)]",
        ));
    }
    Ok(o)
}

/// `Option<T>` → (`T`, true).
fn unwrap_option(ty: &Type) -> (&Type, bool) {
    if let Type::Path(tp) = ty
        && let Some(seg) = tp.path.segments.last()
        && seg.ident == "Option"
        && let PathArguments::AngleBracketed(args) = &seg.arguments
        && let Some(GenericArgument::Type(inner)) = args.args.first()
    {
        return (inner, true);
    }
    (ty, false)
}

fn kind_of(ty: &Type) -> TokenStream {
    let name = match ty {
        Type::Path(tp) => tp.path.segments.last().map(|s| s.ident.to_string()),
        _ => None,
    };
    match name.as_deref().unwrap_or_default() {
        "String" | "Uuid" | "char" => quote!(Text),
        "bool" => quote!(Bool),
        "f32" | "f64" => quote!(Float),
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64" | "u128"
        | "usize" => quote!(Integer),
        "NaiveDate" => quote!(Date),
        "NaiveDateTime" => quote!(DateTime),
        _ => quote!(Other),
    }
}

// --- the names serde uses in JSON ---

fn serde_text(attrs: &[syn::Attribute], want: &str) -> syn::Result<Option<String>> {
    let mut found = None;
    for attr in attrs.iter().filter(|a| a.path().is_ident("serde")) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident(want) {
                if !meta.input.peek(Token![=]) {
                    return Err(meta.error(format!(
                        "AdminModel only understands `{want} = \"...\"`, the same both ways"
                    )));
                }
                found = Some(meta.value()?.parse::<LitStr>()?.value());
                return Ok(());
            }
            skip_value(&meta)
        })?;
    }
    Ok(found)
}

fn serde_flag(attrs: &[syn::Attribute], want: &str) -> syn::Result<bool> {
    let mut found = false;
    for attr in attrs.iter().filter(|a| a.path().is_ident("serde")) {
        attr.parse_nested_meta(|meta| {
            found |= meta.path.is_ident(want);
            skip_value(&meta)
        })?;
    }
    Ok(found)
}

/// Step over the value of an option that is not ours (`default = "f"`, `bound(...)`).
fn skip_value(meta: &syn::meta::ParseNestedMeta) -> syn::Result<()> {
    if meta.input.peek(Token![=]) {
        meta.value()?.parse::<syn::Expr>()?;
    } else if meta.input.peek(syn::token::Paren) {
        let inner;
        syn::parenthesized!(inner in meta.input);
        inner.parse::<TokenStream>()?;
    }
    Ok(())
}

fn rename(field: &str, rule: Option<&str>) -> String {
    let capital = |word: &str| {
        let mut chars = word.chars();
        chars
            .next()
            .map(|c| c.to_uppercase().chain(chars).collect::<String>())
            .unwrap_or_default()
    };
    let pascal = || field.split('_').map(capital).collect::<String>();
    match rule {
        Some("camelCase") => {
            let pascal = pascal();
            let mut chars = pascal.chars();
            chars
                .next()
                .map(|c| c.to_lowercase().chain(chars).collect())
                .unwrap_or_default()
        }
        Some("PascalCase") => pascal(),
        Some("kebab-case") => field.replace('_', "-"),
        Some("SCREAMING-KEBAB-CASE") => field.replace('_', "-").to_uppercase(),
        Some("SCREAMING_SNAKE_CASE" | "UPPERCASE") => field.to_uppercase(),
        _ => field.to_string(),
    }
}

/// `due_date` and `DueDate` → `Due date`.
fn words(ident: &str) -> String {
    let mut out = String::new();
    for c in ident.trim_matches('_').chars() {
        if out.is_empty() {
            out.extend(c.to_uppercase());
        } else if c == '_' {
            out.push(' ');
        } else if c.is_uppercase() && out.chars().last().is_some_and(|p| p.is_lowercase()) {
            out.push(' ');
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn plural_of(name: &str) -> String {
    let before_last = name.chars().rev().nth(1);
    match name.strip_suffix('y') {
        Some(stem) if before_last.is_some_and(|c| !"aeiou".contains(c)) => format!("{stem}ies"),
        _ if ["s", "x", "ch", "sh"].iter().any(|end| name.ends_with(end)) => format!("{name}es"),
        _ => format!("{name}s"),
    }
}
