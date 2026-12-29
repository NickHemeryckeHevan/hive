use std::future::Future;
use std::marker::PhantomData;
use std::sync::Arc;

use http::Method;

use crate::error::HttpError;
use crate::extract::{BoxFuture, FromRequest, FromRequestParts};
use crate::request::Request;
use crate::response::{IntoResponse, Response};

/// Return type for Flask-style handlers: `async fn index() -> Reply { "Hello" }`.
///
/// With the route macros, a handler declared `-> Reply` can end with (or `return`) anything
/// that turns into a response: a string, `json!({...})`, `Html(...)`, `redirect(...)`,
/// `(body, 201)`, … and use `?` on any error.
///
/// `-> Reply<Json<Task>>` also says what comes out. The compiler then checks it, and the API docs
/// and TypeScript types know it. You still end with just `Json(task)`.
pub type Reply<T = Response> = Result<T, HttpError>;

/// How a handler declared `-> Reply<T>` may end: with a `T`, or a `Result` of it.
pub trait IntoTyped<T> {
    fn into_typed(self) -> Result<T, HttpError>;
}

impl<T> IntoTyped<T> for T {
    fn into_typed(self) -> Result<T, HttpError> {
        Ok(self)
    }
}

impl<T, E: Into<HttpError>> IntoTyped<T> for Result<T, E> {
    fn into_typed(self) -> Result<T, HttpError> {
        self.map_err(Into::into)
    }
}

/// Trait for handler return types: either any [`IntoResponse`] or `Result<T, E>` where `E: Into<HttpError>`.
///
/// Returning `Err(...)` routes into the Blueprint/App error handler pipeline (just like Flask's `abort()`).
pub trait IntoHandlerResult {
    fn into_handler_result(self) -> Result<Response, HttpError>;
}

impl<T: IntoResponse> IntoHandlerResult for T {
    fn into_handler_result(self) -> Result<Response, HttpError> {
        Ok(self.into_response())
    }
}

impl<T: IntoResponse, E: Into<HttpError>> IntoHandlerResult for Result<T, E> {
    fn into_handler_result(self) -> Result<Response, HttpError> {
        match self {
            Ok(val) => Ok(val.into_response()),
            Err(err) => Err(err.into()),
        }
    }
}

/// Type-erased async route handler stored inside the compiled router.
pub trait ErasedHandler: Send + Sync + 'static {
    fn call(&self, req: Request) -> BoxFuture<'static, Result<Response, HttpError>>;
}

/// Marker distinguishing handlers that only use `FromRequestParts` vs handlers that consume the body.
pub struct PartsOnly;
pub struct WithBody;

/// Trait implemented automatically for async functions taking `0..=8` `FromRequestParts` extractors
/// plus an optional final `FromRequest` body extractor.
pub trait Handler<Args>: Clone + Send + Sync + 'static {
    fn call(&self, req: Request) -> BoxFuture<'static, Result<Response, HttpError>>;
}

/// Convert any [`Handler`] into a type-erased [`Arc<dyn ErasedHandler>`].
pub fn into_erased<H, Args>(handler: H) -> Arc<dyn ErasedHandler>
where
    H: Handler<Args>,
    Args: Send + Sync + 'static,
{
    Arc::new(HandlerWrapper {
        handler,
        _marker: PhantomData,
    })
}

struct HandlerWrapper<H, Args> {
    handler: H,
    _marker: PhantomData<fn() -> Args>,
}

impl<H, Args> ErasedHandler for HandlerWrapper<H, Args>
where
    H: Handler<Args>,
    Args: Send + Sync + 'static,
{
    fn call(&self, req: Request) -> BoxFuture<'static, Result<Response, HttpError>> {
        self.handler.call(req)
    }
}

// 0-arg handler
impl<F, Fut, Res> Handler<(PartsOnly,)> for F
where
    F: Fn() -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Res> + Send + 'static,
    Res: IntoHandlerResult,
{
    fn call(&self, _req: Request) -> BoxFuture<'static, Result<Response, HttpError>> {
        let f = self.clone();
        Box::pin(async move { f().await.into_handler_result() })
    }
}

// 1-arg body-only handler
impl<F, Fut, Res, B> Handler<(WithBody, B)> for F
where
    F: Fn(B) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Res> + Send + 'static,
    Res: IntoHandlerResult,
    B: FromRequest + 'static,
{
    fn call(&self, req: Request) -> BoxFuture<'static, Result<Response, HttpError>> {
        let f = self.clone();
        Box::pin(async move {
            let body_arg = B::from_request(req).await?;
            f(body_arg).await.into_handler_result()
        })
    }
}

macro_rules! impl_handler_parts {
    ($($ty:ident),+) => {
        #[allow(non_snake_case)]
        impl<F, Fut, Res, $($ty),+> Handler<(PartsOnly, $($ty),+)> for F
        where
            F: Fn($($ty),+) -> Fut + Clone + Send + Sync + 'static,
            Fut: Future<Output = Res> + Send + 'static,
            Res: IntoHandlerResult,
            $($ty: FromRequestParts + 'static),+
        {
            fn call(&self, req: Request) -> BoxFuture<'static, Result<Response, HttpError>> {
                let f = self.clone();
                Box::pin(async move {
                    let (mut parts, _body) = req.into_parts();
                    $(
                        let $ty = $ty::from_request_parts(&mut parts).await?;
                    )+
                    f($($ty),+).await.into_handler_result()
                })
            }
        }

        #[allow(non_snake_case)]
        impl<F, Fut, Res, $($ty),+, Last> Handler<(WithBody, $($ty),+, Last)> for F
        where
            F: Fn($($ty),+, Last) -> Fut + Clone + Send + Sync + 'static,
            Fut: Future<Output = Res> + Send + 'static,
            Res: IntoHandlerResult,
            $($ty: FromRequestParts + 'static),+,
            Last: FromRequest + 'static,
        {
            fn call(&self, req: Request) -> BoxFuture<'static, Result<Response, HttpError>> {
                let f = self.clone();
                Box::pin(async move {
                    let (mut parts, body) = req.into_parts();
                    $(
                        let $ty = $ty::from_request_parts(&mut parts).await?;
                    )+
                    let last = Last::from_request(Request::new(parts, body)).await?;
                    f($($ty),+, last).await.into_handler_result()
                })
            }
        }
    };
}

impl_handler_parts!(T1);
impl_handler_parts!(T1, T2);
impl_handler_parts!(T1, T2, T3);
impl_handler_parts!(T1, T2, T3, T4);
impl_handler_parts!(T1, T2, T3, T4, T5);
impl_handler_parts!(T1, T2, T3, T4, T5, T6);
impl_handler_parts!(T1, T2, T3, T4, T5, T6, T7);
impl_handler_parts!(T1, T2, T3, T4, T5, T6, T7, T8);

/// A route: rule, methods, endpoint name and handler. The route macros make one per handler.
pub struct RouteSpec {
    pub rule: String,
    pub methods: Vec<Method>,
    pub endpoint: String,
    pub handler: Arc<dyn ErasedHandler>,
    /// Type of the handler function of a macro route, so self-registration skips routes
    /// that were also added by hand with `.route(handler)`.
    pub source: Option<std::any::TypeId>,
    /// What the macro knows about the handler, for the API docs.
    pub doc: crate::doc::RouteDoc,
}

/// `TypeId` of a value's type; the route macros use it to tie a handler function to its route.
#[doc(hidden)]
pub fn type_id_of<T: 'static>(_: &T) -> std::any::TypeId {
    std::any::TypeId::of::<T>()
}

/// The macro routes of handler function `F` (as passed to `.route(handler)`).
pub(crate) fn macro_routes_of<F: 'static>() -> Result<Vec<RouteSpec>, String> {
    let want = std::any::TypeId::of::<F>();
    let specs: Vec<RouteSpec> = crate::auto::routes()
        .filter(|r| (r.id)() == want)
        .map(|r| (r.make)())
        .collect();
    if specs.is_empty() {
        return Err(format!(
            "`.route({})` needs a function with a route attribute like #[get(\"/\")]; \
             for a closure use `.add_route(...)` or `.get(...)`",
            std::any::type_name::<F>()
        ));
    }
    Ok(specs)
}
