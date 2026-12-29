//! Flask-style attribute macros for Hive: `#[get]`, `#[post]`, `#[route]`, …,
//! `#[websocket]`, `#[before_request]`, `#[after_request]`, `#[teardown_request]` and
//! `#[errorhandler]`.
//!
//! What they do on top of plain functions:
//! - **Route values as arguments**: in `#[get("/users/<int:id>")]`, an argument named `id`
//!   (`id: i64`) is filled from the URL. No `Path(id): Path<i64>` needed.
//! - **`-> Reply` bodies**: a handler returning `Reply` may end with (or `return`) anything
//!   that turns into a response, and use `?` on any error.
//! - **Self-registration**: routes and hooks are added by `App::build()`; `blueprint = api`
//!   puts them on the registered blueprint named `api`.

mod admin;
mod jobs;
mod schema;

use std::collections::HashSet;

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::visit_mut::VisitMut;
use syn::{
    Expr, ExprArray, ExprAsync, ExprClosure, ExprReturn, FnArg, GenericArgument, Item, ItemFn, Lit,
    LitInt, LitStr, Pat, PathArguments, ReturnType, Stmt, Token, Type, parse_macro_input,
    parse_quote,
};

// ---------------------------------------------------------------------------------------------
// Attribute arguments: optional literals first (`"/path"`, `404`), then `key = value` pairs.

#[derive(Default)]
struct AttrArgs {
    literals: Vec<Lit>,
    methods: Option<Vec<String>>,
    endpoint: Option<LitStr>,
    blueprint: Option<String>,
    hidden: bool,
}

impl Parse for AttrArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut args = AttrArgs::default();
        while !input.is_empty() {
            if input.peek(Lit) {
                args.literals.push(input.parse()?);
            } else {
                let key: syn::Ident = input.parse()?;
                let _eq: Token![=] = input.parse()?;
                let value: Expr = input.parse()?;
                match key.to_string().as_str() {
                    "methods" => args.methods = Some(parse_methods(value)?),
                    "endpoint" => match value {
                        Expr::Lit(syn::ExprLit {
                            lit: Lit::Str(s), ..
                        }) => args.endpoint = Some(s),
                        other => {
                            return Err(syn::Error::new_spanned(
                                other,
                                "endpoint must be a string, e.g. endpoint = \"home\"",
                            ));
                        }
                    },
                    "blueprint" => args.blueprint = Some(blueprint_name(&value)?),
                    "docs" => match value {
                        Expr::Lit(syn::ExprLit {
                            lit: Lit::Bool(shown),
                            ..
                        }) => args.hidden = !shown.value,
                        other => {
                            return Err(syn::Error::new_spanned(other, "write docs = false"));
                        }
                    },
                    _ => {
                        return Err(syn::Error::new_spanned(
                            key,
                            "expected `methods`, `endpoint`, `blueprint` or `docs`",
                        ));
                    }
                }
            }
            if input.is_empty() {
                break;
            }
            let _comma: Token![,] = input.parse()?;
        }
        Ok(args)
    }
}

fn parse_methods(value: Expr) -> syn::Result<Vec<String>> {
    let Expr::Array(ExprArray { elems, .. }) = value else {
        return Err(syn::Error::new_spanned(
            value,
            "methods must be an array of strings, e.g. methods = [\"GET\", \"POST\"]",
        ));
    };
    elems
        .into_iter()
        .map(|elem| match elem {
            Expr::Lit(syn::ExprLit {
                lit: Lit::Str(s), ..
            }) => Ok(s.value().to_uppercase()),
            other => Err(syn::Error::new_spanned(
                other,
                "methods entries must be strings like \"GET\"",
            )),
        })
        .collect()
}

/// `blueprint = api`, `blueprint = admin.users` or `blueprint = "api"`.
fn blueprint_name(value: &Expr) -> syn::Result<String> {
    match value {
        Expr::Lit(syn::ExprLit {
            lit: Lit::Str(s), ..
        }) => Ok(s.value()),
        Expr::Path(_) | Expr::Field(_) => Ok(quote!(#value).to_string().replace(' ', "")),
        other => Err(syn::Error::new_spanned(
            other,
            "blueprint must be a name, e.g. blueprint = api",
        )),
    }
}

fn blueprint_tokens(bp: &Option<String>) -> TokenStream2 {
    match bp {
        Some(name) => quote!(::core::option::Option::Some(#name)),
        None => quote!(::core::option::Option::None),
    }
}

// ---------------------------------------------------------------------------------------------
// `-> Reply` bodies: wrap the tail and every `return` so any response-like value is accepted.

fn returns_reply(func: &ItemFn) -> bool {
    let ReturnType::Type(_, ty) = &func.sig.output else {
        return false;
    };
    let Type::Path(tp) = ty.as_ref() else {
        return false;
    };
    tp.path
        .segments
        .last()
        .is_some_and(|seg| seg.ident == "Reply" && seg.arguments.is_empty())
}

/// The `T` of a handler that says `-> Reply<T>`.
fn typed_reply(func: &ItemFn) -> Option<Type> {
    let ReturnType::Type(_, ty) = &func.sig.output else {
        return None;
    };
    generic_arg(ty, &["Reply"])
}

/// `Json<Task>` with `["Json"]` → `Task`.
fn generic_arg(ty: &Type, names: &[&str]) -> Option<Type> {
    let Type::Path(tp) = ty else { return None };
    let seg = tp.path.segments.last()?;
    if !names.contains(&seg.ident.to_string().as_str()) {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &seg.arguments else {
        return None;
    };
    args.args.iter().find_map(|arg| match arg {
        GenericArgument::Type(ty) => Some(ty.clone()),
        _ => None,
    })
}

/// `Ok(x)` → `Ok(x.into_response())`, `Err(e)` → `Err(e.into())`, anything else →
/// `IntoHandlerResult::into_handler_result(x)`.
/// With `-> Reply<T>` the value must be a `T`, and stays one.
fn wrap_reply_expr(expr: Expr, typed: Option<&Type>) -> Expr {
    if let Expr::Call(call) = &expr
        && let Expr::Path(p) = call.func.as_ref()
        && p.path.segments.len() == 1
        && call.args.len() == 1
    {
        let arg = &call.args[0];
        let name = p.path.segments[0].ident.to_string();
        if name == "Ok" && typed.is_some() {
            return expr;
        }
        if name == "Ok" {
            return parse_quote!(::core::result::Result::Ok(
                hive_core::IntoResponse::into_response(#arg)
            ));
        }
        if name == "Err" {
            return parse_quote!(::core::result::Result::Err(::core::convert::Into::into(#arg)));
        }
    }
    match typed {
        Some(ty) => parse_quote!(hive_core::IntoTyped::<#ty>::into_typed(#expr)),
        None => parse_quote!(hive_core::IntoHandlerResult::into_handler_result(#expr)),
    }
}

/// `abort!(...)` and `return ...` already leave the function; don't wrap them again.
fn is_diverging(expr: &Expr) -> bool {
    match expr {
        Expr::Return(_) => true,
        Expr::Macro(m) => m
            .mac
            .path
            .segments
            .last()
            .is_some_and(|s| s.ident == "abort"),
        _ => false,
    }
}

struct ReturnWrapper {
    typed: Option<Type>,
}

impl VisitMut for ReturnWrapper {
    // `return` inside these belongs to them, not to the handler.
    fn visit_expr_closure_mut(&mut self, _: &mut ExprClosure) {}
    fn visit_expr_async_mut(&mut self, _: &mut ExprAsync) {}
    fn visit_item_mut(&mut self, _: &mut Item) {}

    fn visit_expr_return_mut(&mut self, ret: &mut ExprReturn) {
        let inner = match ret.expr.take() {
            Some(e) => {
                let mut e = *e;
                self.visit_expr_mut(&mut e);
                e
            }
            None => parse_quote!(()),
        };
        ret.expr = Some(Box::new(wrap_reply_expr(inner, self.typed.as_ref())));
    }
}

/// Lets a function declared `-> Reply<()>` or `-> Reply<Json<T>>` end without `Ok(...)`.
pub(crate) fn rewrite_typed_body(func: &mut ItemFn) {
    if typed_reply(func).is_some() {
        rewrite_reply_body(func);
    }
}

fn rewrite_reply_body(func: &mut ItemFn) {
    let typed = typed_reply(func);
    let mut wrapper = ReturnWrapper {
        typed: typed.clone(),
    };
    wrapper.visit_block_mut(&mut func.block);
    match func.block.stmts.last_mut() {
        Some(Stmt::Expr(tail, None)) if !is_diverging(tail) => {
            let inner = tail.clone();
            *tail = wrap_reply_expr(inner, typed.as_ref());
        }
        Some(Stmt::Expr(_, None)) => {}
        _ => func.block.stmts.push(Stmt::Expr(
            wrap_reply_expr(parse_quote!(()), typed.as_ref()),
            None,
        )),
    }
    func.attrs.push(parse_quote!(#[allow(unreachable_code)]));
}

// ---------------------------------------------------------------------------------------------
// Routes

/// Names of the `<converter:name>` / `<name>` parts of a Flask-style rule.
fn rule_param_names(rule: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut rest = rule;
    while let Some(start) = rest.find('<') {
        let Some(len) = rest[start..].find('>') else {
            break;
        };
        let inside = &rest[start + 1..start + len];
        let name = inside.rsplit(':').next().unwrap_or(inside).trim();
        if !name.is_empty() {
            names.insert(name.to_string());
        }
        rest = &rest[start + len + 1..];
    }
    names
}

/// Plain value types that can only come from the URL (not extractors).
fn looks_like_url_value(ty: &Type) -> bool {
    const PLAIN: &[&str] = &[
        "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize",
        "f32", "f64", "bool", "char", "String", "Uuid",
    ];
    match ty {
        Type::Path(tp) => {
            tp.qself.is_none()
                && tp.path.segments.last().is_some_and(|seg| {
                    seg.arguments.is_empty() && PLAIN.contains(&seg.ident.to_string().as_str())
                })
        }
        _ => false,
    }
}

/// Whether another route attribute follows on the same function (`#[get("/")] #[get("/home")]`).
fn has_more_routes(func: &ItemFn) -> bool {
    const ROUTES: &[&str] = &[
        "route",
        "get",
        "post",
        "put",
        "delete",
        "patch",
        "head",
        "websocket",
    ];
    func.attrs.iter().any(|attr| {
        attr.path()
            .segments
            .last()
            .is_some_and(|seg| ROUTES.contains(&seg.ident.to_string().as_str()))
    })
}

/// How the generated wrapper fills the arguments of a handler.
struct BoundArgs {
    /// Extractor arguments the wrapper takes, in order.
    wrapper_args: Vec<TokenStream2>,
    /// `let __hive_a0: i64 = __hive_path.get("id")?;`
    path_lets: Vec<TokenStream2>,
    /// What the wrapper passes to the handler, in order.
    call_args: Vec<syn::Ident>,
    /// The argument that takes the open connection of a `#[websocket]` handler.
    socket: Option<syn::Ident>,
}

/// Arguments named like a route value (`id` for `<int:id>`) are filled from the URL, the others
/// are extractors.
fn bind_args(rule: &LitStr, func: &ItemFn, websocket: bool) -> syn::Result<BoundArgs> {
    let params = rule_param_names(&rule.value());
    let mut bound = BoundArgs {
        wrapper_args: Vec::new(),
        path_lets: Vec::new(),
        call_args: Vec::new(),
        socket: None,
    };

    for (i, input) in func.sig.inputs.iter().enumerate() {
        let FnArg::Typed(arg) = input else {
            return Err(syn::Error::new_spanned(
                input,
                "route handlers can't take `self`",
            ));
        };
        let ty = &arg.ty;
        let local = format_ident!("__hive_a{}", i);
        let name = match arg.pat.as_ref() {
            Pat::Ident(pi) => Some(pi.ident.to_string()),
            _ => None,
        };
        let is_socket = matches!(ty.as_ref(), Type::Path(tp)
            if tp.path.segments.last().is_some_and(|seg| seg.ident == "WebSocket"));

        match name {
            Some(name) if params.contains(&name) => {
                bound
                    .path_lets
                    .push(quote! { let #local: #ty = __hive_path.get::<#ty>(#name)?; });
            }
            Some(name) if looks_like_url_value(ty) => {
                let mut known: Vec<_> = params.iter().map(|p| format!("`{p}`")).collect();
                known.sort();
                let hint = if known.is_empty() {
                    "the rule has no values".to_string()
                } else {
                    format!("the rule has {}", known.join(", "))
                };
                return Err(syn::Error::new_spanned(
                    &arg.pat,
                    format!(
                        "`{name}` is not a value in the URL rule \"{}\" ({hint}); name the argument \
                         like the `<...>` part, or use an extractor such as `Query<T>`",
                        rule.value()
                    ),
                ));
            }
            _ if is_socket && websocket => bound.socket = Some(local.clone()),
            _ if is_socket => {
                return Err(syn::Error::new_spanned(
                    ty,
                    "a `WebSocket` argument needs #[websocket(\"/path\")]",
                ));
            }
            _ => bound.wrapper_args.push(quote! { #local: #ty }),
        }
        bound.call_args.push(local);
    }
    Ok(bound)
}

struct Route {
    rule: LitStr,
    methods: Vec<String>,
    endpoint: Option<LitStr>,
    blueprint: Option<String>,
    websocket: bool,
    hidden: bool,
}

/// What the handler takes and returns, read from its signature.
fn route_doc(route: &Route, func: &ItemFn) -> TokenStream2 {
    // Asks for a description without requiring `#[derive(Schema)]`.
    let schema_of = |ty: &Type| {
        quote!({
            use hive_core::doc::{WithSchema as _, WithoutSchema as _};
            (&hive_core::doc::Probe::<#ty>::new()).schema_ref()
        })
    };
    let rust = |ty: &Type| quote!(#ty).to_string().replace(' ', "");

    let inputs = func.sig.inputs.iter().filter_map(|input| {
        let FnArg::Typed(arg) = input else {
            return None;
        };
        for (name, kind) in [
            ("Json", quote!(Json)),
            ("Form", quote!(Form)),
            ("Query", quote!(Query)),
        ] {
            if let Some(inner) = generic_arg(&arg.ty, &[name]) {
                let (schema, rust) = (schema_of(&inner), rust(&inner));
                return Some(quote!(hive_core::doc::InputDoc {
                    kind: hive_core::doc::InputKind::#kind,
                    rust: #rust,
                    schema: #schema,
                }));
            }
        }
        is_named(&arg.ty, "Files").then(|| {
            quote!(hive_core::doc::InputDoc {
                kind: hive_core::doc::InputKind::Files,
                rust: "Files",
                schema: ::core::option::Option::None,
            })
        })
    });

    let returned = match &func.sig.output {
        ReturnType::Type(_, ty) => {
            Some(generic_arg(ty, &["Reply", "Result"]).unwrap_or_else(|| (**ty).clone()))
        }
        ReturnType::Default => None,
    };
    let json = returned.as_ref().and_then(|ty| {
        let made = generic_arg(ty, &["Created"]).map(|inner| (201u16, inner));
        made.or_else(|| generic_arg(ty, &["Json"]).map(|inner| (200, inner)))
    });
    let output = match (&json, &returned) {
        (Some((status, inner)), _) => {
            let (schema, rust) = (schema_of(inner), rust(inner));
            quote!(Json { status: #status, rust: #rust, schema: #schema })
        }
        (_, None) => quote!(Empty),
        (_, Some(ty)) => match ty {
            Type::Tuple(tuple) if tuple.elems.is_empty() => quote!(Empty),
            Type::Reference(_) => quote!(Text),
            ty if is_named(ty, "StatusCode") => quote!(Empty),
            ty if is_named(ty, "String") => quote!(Text),
            ty if is_named(ty, "Html") => quote!(Html),
            ty if is_named(ty, "Events") => quote!(Events),
            _ => quote!(Unknown),
        },
    };

    let text = schema::doc_text(&func.attrs);
    let listed = !route.hidden && !route.websocket;
    quote! {
        hive_core::doc::RouteDoc {
            text: #text,
            inputs: vec![#(#inputs),*],
            output: hive_core::doc::OutputDoc::#output,
            listed: #listed,
        }
    }
}

fn is_named(ty: &Type, name: &str) -> bool {
    matches!(ty, Type::Path(tp) if tp.path.segments.last().is_some_and(|seg| seg.ident == name))
}

fn expand_route(route: Route, mut func: ItemFn) -> syn::Result<TokenStream2> {
    let rule = &route.rule;
    if func.sig.asyncness.is_none() {
        return Err(syn::Error::new_spanned(
            func.sig.fn_token,
            "route handlers must be `async fn`",
        ));
    }

    // The handler stays a normal function with its own name (callable, e.g. from tests).
    let fn_ident = func.sig.ident.clone();
    let endpoint_str = route
        .endpoint
        .as_ref()
        .map(|s| s.value())
        .unwrap_or_else(|| fn_ident.to_string());

    let doc = route_doc(&route, &func);
    if (returns_reply(&func) || typed_reply(&func).is_some()) && !has_more_routes(&func) {
        rewrite_reply_body(&mut func);
    }

    let BoundArgs {
        wrapper_args,
        path_lets,
        call_args,
        socket,
    } = bind_args(rule, &func, route.websocket)?;

    let call = quote!(hive_core::IntoHandlerResult::into_handler_result(
        #fn_ident(#(#call_args),*).await
    ));
    let (upgrade_arg, body) = if route.websocket {
        let Some(socket) = socket else {
            return Err(syn::Error::new_spanned(
                &func.sig,
                "#[websocket] handlers need the connection: `async fn chat(mut ws: WebSocket)`",
            ));
        };
        (
            quote!(__hive_up: hive_ws::WebSocketUpgrade,),
            quote!(::core::result::Result::Ok(
                __hive_up.run(move |#socket| async move { #call })
            )),
        )
    } else {
        (quote!(), call)
    };

    let (wrapper, handler_expr) = if path_lets.is_empty() && !route.websocket {
        (quote!(), quote!(hive_core::into_erased(#fn_ident)))
    } else {
        let wrapper = quote! {
            async fn __hive_wrap(
                __hive_path: hive_core::PathParams,
                #upgrade_arg
                #(#wrapper_args),*
            ) -> hive_core::Reply {
                #(#path_lets)*
                #body
            }
        };
        (wrapper, quote!(hive_core::into_erased(__hive_wrap)))
    };

    let method_exprs = route.methods.iter().map(|m| {
        quote! { hive_core::Method::from_bytes(#m.as_bytes()).expect("valid HTTP method") }
    });
    let bp = blueprint_tokens(&route.blueprint);

    Ok(quote! {
        #func

        const _: () = {
            #wrapper

            fn __hive_id() -> ::std::any::TypeId {
                hive_core::type_id_of(&#fn_ident)
            }
            fn __hive_make() -> hive_core::RouteSpec {
                hive_core::RouteSpec {
                    rule: #rule.to_string(),
                    methods: vec![#(#method_exprs),*],
                    endpoint: #endpoint_str.to_string(),
                    handler: #handler_expr,
                    source: ::core::option::Option::Some(__hive_id()),
                    doc: #doc,
                }
            }
            hive_core::inventory::submit! {
                hive_core::AutoRoute { blueprint: #bp, id: __hive_id, make: __hive_make }
            }
        };
    })
}

fn route_with_methods(
    attr: TokenStream,
    item: TokenStream,
    fixed_method: Option<&str>,
    websocket: bool,
) -> TokenStream {
    let args = parse_macro_input!(attr as AttrArgs);
    let func = parse_macro_input!(item as ItemFn);

    let rule = match args.literals.as_slice() {
        [Lit::Str(s)] => s.clone(),
        _ => {
            return syn::Error::new(
                Span::call_site(),
                "expected the URL rule first, e.g. #[get(\"/users/<int:id>\")]",
            )
            .to_compile_error()
            .into();
        }
    };
    let methods = match (fixed_method, args.methods) {
        (Some(m), None) => vec![m.to_string()],
        (Some(_), Some(_)) => {
            return syn::Error::new(
                Span::call_site(),
                "`methods` only goes with #[route(...)]; #[get]/#[post]/… already set it",
            )
            .to_compile_error()
            .into();
        }
        (None, Some(ms)) if !ms.is_empty() => ms,
        (None, _) => vec!["GET".to_string()],
    };
    let route = Route {
        rule,
        methods,
        endpoint: args.endpoint,
        blueprint: args.blueprint,
        websocket,
        hidden: args.hidden,
    };
    expand_route(route, func)
        .unwrap_or_else(|err| err.to_compile_error())
        .into()
}

/// A WebSocket route. The function runs as long as the connection is open:
///
/// ```ignore
/// #[websocket("/echo")]
/// async fn echo(mut ws: WebSocket) -> Reply {
///     while let Some(msg) = ws.recv().await {
///         ws.send(msg).await?;
///     }
/// }
/// ```
///
/// Before-request hooks run before the connection opens, so they can refuse it.
#[proc_macro_attribute]
pub fn websocket(attr: TokenStream, item: TokenStream) -> TokenStream {
    route_with_methods(attr, item, Some("GET"), true)
}

/// Flask-style route: `#[route("/items/<int:id>", methods = ["GET", "POST"], blueprint = api)]`.
#[proc_macro_attribute]
pub fn route(attr: TokenStream, item: TokenStream) -> TokenStream {
    route_with_methods(attr, item, None, false)
}

macro_rules! define_method_macro {
    ($name:ident, $method:literal) => {
        #[doc = concat!("`#[", stringify!($name), "(\"/path\", blueprint = name)]`: a ", $method, " route.")]
        #[proc_macro_attribute]
        pub fn $name(attr: TokenStream, item: TokenStream) -> TokenStream {
            route_with_methods(attr, item, Some($method), false)
        }
    };
}

define_method_macro!(get, "GET");
define_method_macro!(post, "POST");
define_method_macro!(put, "PUT");
define_method_macro!(delete, "DELETE");
define_method_macro!(patch, "PATCH");
define_method_macro!(head, "HEAD");

// ---------------------------------------------------------------------------------------------
// Hooks

enum HookKind {
    Before,
    After,
    Teardown,
    Error(Option<LitInt>),
}

fn expand_hook(args: AttrArgs, mut func: ItemFn, kind: HookKind) -> TokenStream2 {
    if func.sig.asyncness.is_none() {
        return syn::Error::new_spanned(func.sig.fn_token, "hooks must be `async fn`")
            .to_compile_error();
    }
    if matches!(kind, HookKind::Error(_)) && returns_reply(&func) {
        rewrite_reply_body(&mut func);
    }
    let fn_ident = &func.sig.ident;
    let bp = blueprint_tokens(&args.blueprint);

    let (ret_ty, make_body, variant) = match &kind {
        HookKind::Before => (
            quote!(hive_core::hooks::BeforeHook),
            quote!(hive_core::before_hook_from_fn(#fn_ident)),
            quote!(hive_core::AutoHookKind::Before(__hive_make)),
        ),
        HookKind::After => (
            quote!(hive_core::hooks::AfterHook),
            quote!(hive_core::after_hook_from_fn(#fn_ident)),
            quote!(hive_core::AutoHookKind::After(__hive_make)),
        ),
        HookKind::Teardown => {
            let hook = if func.sig.inputs.is_empty() {
                quote!(|_err| #fn_ident())
            } else {
                quote!(#fn_ident)
            };
            (
                quote!(hive_core::hooks::TeardownHook),
                quote!(hive_core::teardown_hook_from_fn(#hook)),
                quote!(hive_core::AutoHookKind::Teardown(__hive_make)),
            )
        }
        HookKind::Error(code) => (
            quote!(hive_core::hooks::ErrorHandlerFn),
            quote!(hive_core::error_handler_from_fn(#fn_ident)),
            match code {
                Some(code) => quote!(hive_core::AutoHookKind::Error(#code, __hive_make)),
                None => quote!(hive_core::AutoHookKind::Error(0, __hive_make)),
            },
        ),
    };

    quote! {
        #func

        const _: () = {
            fn __hive_make() -> #ret_ty {
                #make_body
            }
            hive_core::inventory::submit! {
                hive_core::AutoHook { blueprint: #bp, kind: #variant }
            }
        };
    }
}

fn no_literals(args: &AttrArgs, what: &str) -> Option<TokenStream> {
    (!args.literals.is_empty()).then(|| {
        syn::Error::new(
            Span::call_site(),
            format!("{what} only takes `blueprint = name`"),
        )
        .to_compile_error()
        .into()
    })
}

/// Runs before every request (or every request of `blueprint = name`), like Flask's
/// `@app.before_request`. `async fn f()`, optionally returning `Option<Response>`
/// (`Some` answers the request right away) or a `Result` of those.
#[proc_macro_attribute]
pub fn before_request(attr: TokenStream, item: TokenStream) -> TokenStream {
    let args = parse_macro_input!(attr as AttrArgs);
    if let Some(err) = no_literals(&args, "#[before_request]") {
        return err;
    }
    let func = parse_macro_input!(item as ItemFn);
    expand_hook(args, func, HookKind::Before).into()
}

/// Runs after every request, like Flask's `@app.after_request`:
/// `async fn f(resp: Response) -> Response`.
#[proc_macro_attribute]
pub fn after_request(attr: TokenStream, item: TokenStream) -> TokenStream {
    let args = parse_macro_input!(attr as AttrArgs);
    if let Some(err) = no_literals(&args, "#[after_request]") {
        return err;
    }
    let func = parse_macro_input!(item as ItemFn);
    expand_hook(args, func, HookKind::After).into()
}

/// Runs at the very end of every request, like Flask's `@app.teardown_request`: also after an
/// error, a panic, or when the visitor disconnected. For cleaning up and measuring:
/// `async fn f()` or `async fn f(err: Option<HttpError>)`.
#[proc_macro_attribute]
pub fn teardown_request(attr: TokenStream, item: TokenStream) -> TokenStream {
    let args = parse_macro_input!(attr as AttrArgs);
    if let Some(err) = no_literals(&args, "#[teardown_request]") {
        return err;
    }
    let func = parse_macro_input!(item as ItemFn);
    expand_hook(args, func, HookKind::Teardown).into()
}

/// Error page, like Flask's `@app.errorhandler(404)`. The page gets the status of the error
/// unless it returns its own (`(body, 503)`):
/// `#[errorhandler(404, blueprint = api)] async fn not_found(err: HttpError) -> Reply`.
///
/// Without a status code it handles every error that has no handler of its own.
#[proc_macro_attribute]
pub fn errorhandler(attr: TokenStream, item: TokenStream) -> TokenStream {
    let args = parse_macro_input!(attr as AttrArgs);
    let code = match args.literals.as_slice() {
        [] => None,
        [Lit::Int(code)] => Some(code.clone()),
        _ => {
            return syn::Error::new(
                Span::call_site(),
                "expected a status code, e.g. #[errorhandler(404)], or nothing for all errors",
            )
            .to_compile_error()
            .into();
        }
    };
    let func = parse_macro_input!(item as ItemFn);
    expand_hook(args, func, HookKind::Error(code)).into()
}

/// Describes a struct to the admin panel (`hive` feature `admin`).
///
/// ```ignore
/// #[derive(Clone, Serialize, Deserialize, AdminModel)]
/// struct Task {
///     id: i64, // or another field with #[admin(id)]
///     title: String,
///     #[admin(long, optional, help = "Markdown is fine")]
///     notes: String,
///     #[admin(choices("open", "busy", "done"))]
///     status: String,
///     #[admin(hidden)]
///     internal: Option<String>,
/// }
/// ```
///
/// On a field: `id`, `manual` (an id that people type in, instead of one your store makes),
/// `title` (names the item in headings), `label = "..."`, `help = "..."`, `long`, `optional`,
/// `readonly`, `hidden`, `date`, `datetime`, `choices("a", "b")`.
/// On the struct: `name = "..."`, `plural = "..."`, `readonly`, and for its cell on the first screen
/// `icon = "cart"`, `group = "Shop"`, `waiting("status", "new")` (the number on the cell counts the
/// items with that value).
#[proc_macro_derive(AdminModel, attributes(admin))]
pub fn derive_admin_model(item: TokenStream) -> TokenStream {
    let input = parse_macro_input!(item as syn::DeriveInput);
    admin::expand(input)
        .unwrap_or_else(|err| err.to_compile_error())
        .into()
}

/// Describes a type, and checks values of it before your handler runs:
///
/// ```ignore
/// #[derive(Deserialize, Schema)]
/// struct NewTask {
///     /// Shown in the list.
///     #[check(not_blank, max_length = 100)]
///     title: String,
///     #[check(email, message = "is not an address we can mail to")]
///     owner: Option<String>,
///     #[check(min = 1, max = 5)]
///     priority: u8,
///     #[check(with = not_in_the_past)] // fn(&String) -> Result<(), &'static str>
///     due: String,
/// }
/// ```
///
/// Any handler that takes `Json<NewTask>`, `Form<NewTask>` or `Query<NewTask>` then only gets good
/// ones; others are answered with a 422 that names each field. The rules, doc comments and serde's
/// names also end up in the API docs and TypeScript types.
///
/// Rules: `min`, `max` (numbers), `min_length`, `max_length` (texts and lists), `not_blank`,
/// `email`, `url`, `one_of("a", "b")`, `with = function`, and `message = "..."` for your own words.
/// For a rule about several fields put `#[check(with = function)]` on the type, with
/// `fn(&NewTask, &mut Problems)`.
#[proc_macro_derive(Schema, attributes(check, serde))]
pub fn derive_schema(item: TokenStream) -> TokenStream {
    let input = parse_macro_input!(item as syn::DeriveInput);
    schema::expand(input)
        .unwrap_or_else(|err| err.to_compile_error())
        .into()
}

fn job_macro(attr: TokenStream, item: TokenStream, kind: jobs::Kind) -> TokenStream {
    let args = parse_macro_input!(attr as jobs::JobArgs);
    let func = parse_macro_input!(item as ItemFn);
    jobs::expand(args, func, kind)
        .unwrap_or_else(|err| err.to_compile_error())
        .into()
}

/// Work that is kept in the database until it is done:
///
/// ```ignore
/// #[job]
/// async fn welcome(email: String) -> Reply<()> {
///     mailer().send(&email, "Welcome!").await?;
/// }
///
/// welcome::queue("nora@example.com".into()).await?;            // from a handler
/// welcome::later(Duration::from_secs(3600), email).await?;     // in an hour
/// welcome::queue_in(&tx, email).await?;                        // only if `tx` is committed
/// ```
///
/// When it fails it is tried again, 5 times in total or `#[job(tries = 3)]`, each time after a
/// longer pause. If a server dies halfway another one starts it again, so a job must be able to
/// run twice.
#[proc_macro_attribute]
pub fn job(attr: TokenStream, item: TokenStream) -> TokenStream {
    job_macro(attr, item, jobs::Kind::Queued)
}

/// Runs a function over and over: `#[every("5m")] async fn refresh() -> Reply<()>`. Units: `s`,
/// `m`, `h`, `d`. With a database only one server does it each time.
#[proc_macro_attribute]
pub fn every(attr: TokenStream, item: TokenStream) -> TokenStream {
    job_macro(attr, item, jobs::Kind::Every)
}

/// Runs a function every day at this time, in UTC: `#[daily("03:00")] async fn clean_up()`.
#[proc_macro_attribute]
pub fn daily(attr: TokenStream, item: TokenStream) -> TokenStream {
    job_macro(attr, item, jobs::Kind::Daily)
}

/// The `.sql` files of a folder next to `Cargo.toml`, built into the program:
/// `Db::from_env().migrations(migrations!("migrations"))`.
#[proc_macro]
pub fn migrations(item: TokenStream) -> TokenStream {
    let folder = parse_macro_input!(item as LitStr);
    jobs::migrations(folder)
        .unwrap_or_else(|err| err.to_compile_error())
        .into()
}
