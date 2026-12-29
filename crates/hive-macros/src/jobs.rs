//! `#[job]`, `#[every("5m")]`, `#[daily("03:00")]` and `migrations!("folder")`.

use proc_macro2::TokenStream;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{FnArg, ItemFn, LitInt, LitStr, Pat, Token, Visibility, parse_quote};

#[derive(Default)]
pub struct JobArgs {
    time: Option<LitStr>,
    tries: Option<u32>,
    name: Option<String>,
}

impl Parse for JobArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut args = JobArgs::default();
        while !input.is_empty() {
            if input.peek(LitStr) {
                args.time = Some(input.parse()?);
            } else {
                let key: syn::Ident = input.parse()?;
                let _eq: Token![=] = input.parse()?;
                match key.to_string().as_str() {
                    "tries" => args.tries = Some(input.parse::<LitInt>()?.base10_parse()?),
                    "name" => args.name = Some(input.parse::<LitStr>()?.value()),
                    _ => return Err(syn::Error::new_spanned(key, "expected `tries` or `name`")),
                }
            }
            if !input.is_empty() {
                let _comma: Token![,] = input.parse()?;
            }
        }
        Ok(args)
    }
}

pub enum Kind {
    Queued,
    Every,
    Daily,
}

pub fn expand(args: JobArgs, mut func: ItemFn, kind: Kind) -> syn::Result<TokenStream> {
    if func.sig.asyncness.is_none() {
        return Err(syn::Error::new_spanned(
            func.sig.fn_token,
            "jobs must be `async fn`",
        ));
    }
    let ident = func.sig.ident.clone();
    let name = args.name.clone().unwrap_or_else(|| ident.to_string());
    let tries = args.tries.unwrap_or(5).max(1);

    let mut names = Vec::new();
    let mut types = Vec::new();
    for input in &func.sig.inputs {
        match input {
            FnArg::Typed(arg) => match arg.pat.as_ref() {
                Pat::Ident(pat) => {
                    names.push(pat.ident.clone());
                    types.push(arg.ty.clone());
                }
                other => {
                    return Err(syn::Error::new_spanned(
                        other,
                        "give this argument a plain name",
                    ));
                }
            },
            FnArg::Receiver(_) => {
                return Err(syn::Error::new_spanned(input, "jobs can't take `self`"));
            }
        }
    }

    let when = match (&kind, &args.time) {
        (Kind::Queued, None) => quote!(hive_core::JobTime::Queued),
        (Kind::Queued, Some(time)) => {
            return Err(syn::Error::new_spanned(
                time,
                "#[job] runs when it is queued; for a fixed time use #[every(\"5m\")] or #[daily(\"03:00\")]",
            ));
        }
        (Kind::Every, Some(time)) => {
            let secs = duration(time)?;
            quote!(hive_core::JobTime::Every(#secs))
        }
        (Kind::Daily, Some(time)) => {
            let secs = clock(time)?;
            quote!(hive_core::JobTime::Daily(#secs))
        }
        (Kind::Every, None) => {
            return Err(syn::Error::new_spanned(
                &func.sig.ident,
                "say how often: #[every(\"5m\")]",
            ));
        }
        (Kind::Daily, None) => {
            return Err(syn::Error::new_spanned(
                &func.sig.ident,
                "say at what time (UTC): #[daily(\"03:00\")]",
            ));
        }
    };
    if !matches!(kind, Kind::Queued) && !names.is_empty() {
        return Err(syn::Error::new_spanned(
            &func.sig.inputs,
            "nobody is there to give a scheduled job its arguments",
        ));
    }

    crate::rewrite_typed_body(&mut func);

    let queue = matches!(kind, Kind::Queued).then(|| {
        let vis: Visibility = match &func.vis {
            Visibility::Inherited => parse_quote!(pub(super)),
            // Seen from inside the module, `super` is one further.
            Visibility::Restricted(r) if r.path.is_ident("super") => {
                parse_quote!(pub(in super::super))
            }
            other => other.clone(),
        };
        let mod_vis = &func.vis;
        let doc = format!("Puts the job `{name}` in the queue.");
        quote! {
            #[doc = #doc]
            #[allow(unused_imports, dead_code)]
            #mod_vis mod #ident {
                use super::*;

                /// Do it as soon as possible.
                #vis async fn queue(#(#names: #types),*) -> hive_core::Reply<()> {
                    hive_jobs::add(#name, #tries, ::core::time::Duration::ZERO, &(#(#names,)*)).await
                }

                /// Do it after some time.
                #vis async fn later(
                    delay: ::core::time::Duration
                    #(, #names: #types)*
                ) -> hive_core::Reply<()> {
                    hive_jobs::add(#name, #tries, delay, &(#(#names,)*)).await
                }

                /// Do it once this transaction is committed; if it isn't, don't.
                #vis async fn queue_in(
                    tx: &hive_db::Tx
                    #(, #names: #types)*
                ) -> hive_core::Reply<()> {
                    hive_jobs::add_in(tx, #name, #tries, &(#(#names,)*)).await
                }
            }
        }
    });

    Ok(quote! {
        #func
        #queue

        const _: () = {
            #[allow(unused_variables)]
            fn __hive_run(
                args: hive_core::schema::Value,
            ) -> hive_core::BoxFuture<'static, hive_core::Reply<()>> {
                ::std::boxed::Box::pin(async move {
                    let (#(#names,)*): (#(#types,)*) = hive_core::auto::job_args(args)?;
                    hive_core::Outcome::outcome(#ident(#(#names),*).await)
                })
            }
            hive_core::inventory::submit! {
                hive_core::AutoJob { name: #name, when: #when, tries: #tries, run: __hive_run }
            }
        };
    })
}

/// `30s`, `5m`, `2h`, `1d`, `1h30m`
fn duration(text: &LitStr) -> syn::Result<u64> {
    let wrong =
        || syn::Error::new_spanned(text, "write a time like \"30s\", \"5m\", \"2h\" or \"1d\"");
    let (mut total, mut digits) = (0u64, String::new());
    for c in text.value().chars().filter(|c| !c.is_whitespace()) {
        let unit = match c {
            '0'..='9' => {
                digits.push(c);
                continue;
            }
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86400,
            _ => return Err(wrong()),
        };
        let n: u64 = std::mem::take(&mut digits).parse().map_err(|_| wrong())?;
        total += n.saturating_mul(unit);
    }
    if total == 0 || !digits.is_empty() {
        return Err(wrong());
    }
    Ok(total)
}

/// `03:00` → seconds after midnight.
fn clock(text: &LitStr) -> syn::Result<u64> {
    let raw = text.value();
    let parsed = raw
        .split_once(':')
        .and_then(|(h, m)| Some((h.parse::<u64>().ok()?, m.parse::<u64>().ok()?)));
    match parsed {
        Some((h, m)) if h < 24 && m < 60 => Ok(h * 3600 + m * 60),
        _ => Err(syn::Error::new_spanned(
            text,
            "write a time like \"03:00\" (UTC)",
        )),
    }
}

/// `migrations!("migrations")`: the `.sql` files of a folder, built into the program.
pub fn migrations(folder: LitStr) -> syn::Result<TokenStream> {
    let wrong = |text: String| syn::Error::new_spanned(&folder, text);
    let root = std::env::var("CARGO_MANIFEST_DIR").map_err(|e| wrong(e.to_string()))?;
    let path = std::path::Path::new(&root).join(folder.value());
    let entries = std::fs::read_dir(&path)
        .map_err(|e| wrong(format!("can't read the folder {}: {e}", path.display())))?;
    let mut files = Vec::new();
    for entry in entries {
        let file = entry.map_err(|e| wrong(e.to_string()))?.path();
        if file.extension().is_some_and(|ext| ext == "sql")
            && let (Some(name), Some(full)) =
                (file.file_stem().and_then(|n| n.to_str()), file.to_str())
        {
            files.push((name.to_string(), full.to_string()));
        }
    }
    files.sort();
    let (names, paths): (Vec<_>, Vec<_>) = files.into_iter().unzip();
    let path = path.to_string_lossy();
    Ok(quote! {
        hive_db::Migrations {
            files: &[#((#names, include_str!(#paths))),*],
            folder: #path,
        }
    })
}
