use proc_macro::TokenStream;
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::{Expr, ExprArray, ItemFn, Lit, LitStr, MetaNameValue, Token, parse_macro_input};

struct RouteArgs {
    rule: LitStr,
    methods: Vec<String>,
    endpoint: Option<LitStr>,
}

impl Parse for RouteArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let rule: LitStr = input.parse()?;
        let mut methods = Vec::new();
        let mut endpoint = None;

        while input.peek(Token![,]) {
            let _comma: Token![,] = input.parse()?;
            if input.is_empty() {
                break;
            }
            let nv: MetaNameValue = input.parse()?;
            if nv.path.is_ident("methods") {
                if let Expr::Array(ExprArray { elems, .. }) = nv.value {
                    for elem in elems {
                        if let Expr::Lit(ref lit) = elem
                            && let Lit::Str(ref s) = lit.lit
                        {
                            methods.push(s.value().to_uppercase());
                            continue;
                        }
                        return Err(syn::Error::new_spanned(
                            elem,
                            "methods entries must be string literals like \"GET\"",
                        ));
                    }
                } else {
                    return Err(syn::Error::new_spanned(
                        nv.value,
                        "methods must be an array of strings, e.g. methods = [\"GET\", \"POST\"]",
                    ));
                }
            } else if nv.path.is_ident("endpoint") {
                if let Expr::Lit(ref lit) = nv.value
                    && let Lit::Str(ref s) = lit.lit
                {
                    endpoint = Some(s.clone());
                    continue;
                }
                return Err(syn::Error::new_spanned(
                    nv.value,
                    "endpoint must be a string literal",
                ));
            } else {
                return Err(syn::Error::new_spanned(
                    nv.path,
                    "expected `methods` or `endpoint`",
                ));
            }
        }

        if methods.is_empty() {
            methods.push("GET".to_string());
        }

        Ok(Self {
            rule,
            methods,
            endpoint,
        })
    }
}

struct MethodRouteArgs {
    rule: LitStr,
    endpoint: Option<LitStr>,
}

impl Parse for MethodRouteArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let rule: LitStr = input.parse()?;
        let mut endpoint = None;

        while input.peek(Token![,]) {
            let _comma: Token![,] = input.parse()?;
            if input.is_empty() {
                break;
            }
            let nv: MetaNameValue = input.parse()?;
            if nv.path.is_ident("endpoint") {
                if let Expr::Lit(ref lit) = nv.value
                    && let Lit::Str(ref s) = lit.lit
                {
                    endpoint = Some(s.clone());
                    continue;
                }
                return Err(syn::Error::new_spanned(
                    nv.value,
                    "endpoint must be a string literal",
                ));
            } else {
                return Err(syn::Error::new_spanned(nv.path, "expected `endpoint`"));
            }
        }

        Ok(Self { rule, endpoint })
    }
}

fn expand_route(
    rule: LitStr,
    methods: Vec<String>,
    endpoint: Option<LitStr>,
    mut func: ItemFn,
) -> TokenStream {
    let vis = func.vis.clone();
    let fn_ident = func.sig.ident.clone();
    let inner_ident = format_ident!("__hive_handler_{}", fn_ident);
    let endpoint_str = endpoint
        .map(|s| s.value())
        .unwrap_or_else(|| fn_ident.to_string());

    func.sig.ident = inner_ident.clone();
    func.vis = syn::Visibility::Inherited;

    let method_exprs = methods.iter().map(|m| {
        quote! {
            hive_core::Method::from_bytes(#m.as_bytes()).expect("valid HTTP method")
        }
    });

    let expanded = quote! {
        #[allow(non_camel_case_types)]
        #vis struct #fn_ident;

        #func

        impl hive_core::IntoRouteSpec for #fn_ident {
            fn into_route_spec(self) -> hive_core::RouteSpec {
                hive_core::RouteSpec {
                    rule: #rule.to_string(),
                    methods: vec![#(#method_exprs),*],
                    endpoint: #endpoint_str.to_string(),
                    handler: hive_core::into_erased(#inner_ident),
                }
            }
        }
    };

    TokenStream::from(expanded)
}

/// Flask-style general route attribute:
/// `#[route("/items/<int:id>", methods = ["GET", "POST"])]`
#[proc_macro_attribute]
pub fn route(attr: TokenStream, item: TokenStream) -> TokenStream {
    let args = parse_macro_input!(attr as RouteArgs);
    let func = parse_macro_input!(item as ItemFn);
    expand_route(args.rule, args.methods, args.endpoint, func)
}

macro_rules! define_method_macro {
    ($name:ident, $method:literal) => {
        #[proc_macro_attribute]
        pub fn $name(attr: TokenStream, item: TokenStream) -> TokenStream {
            let args = parse_macro_input!(attr as MethodRouteArgs);
            let func = parse_macro_input!(item as ItemFn);
            expand_route(args.rule, vec![$method.to_string()], args.endpoint, func)
        }
    };
}

define_method_macro!(get, "GET");
define_method_macro!(post, "POST");
define_method_macro!(put, "PUT");
define_method_macro!(delete, "DELETE");
define_method_macro!(patch, "PATCH");
define_method_macro!(head, "HEAD");
