//! The body of a tool behind one type: its JSON arguments are read and checked as the tool's input type, its output
//! becomes JSON.

use std::future::Future;
use std::marker::PhantomData;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::access::Principal;
use crate::error::Error;
use crate::tenancy::TenantContext;

/// The body of a tool: receives the tenant, the caller and JSON arguments, returns a JSON result.
//
// `#[async_trait]`: gọi hàm `async` qua `dyn Trait` (xem `api.rs` của module auth).
#[async_trait::async_trait]
pub(crate) trait ToolHandler: Send + Sync {
    /// Reads and checks `arguments` like [`call`](Self::call), and runs nothing.
    fn check(&self, arguments: &Value) -> Result<(), Error>;

    async fn call(
        &self,
        tenant: TenantContext,
        principal: Principal,
        arguments: Value,
    ) -> Result<Value, Error>;
}

/// The arguments of a tool as its input type `I`, read and checked: the one way in, whether the tool runs now or its call
/// first waits for a person.
fn read_arguments<I>(arguments: &Value) -> Result<I, Error>
where
    I: DeserializeOwned + crate::http::Validate + crate::http::Schema,
{
    let none = Value::Object(Map::new());
    let arguments = if arguments.is_null() { &none } else { arguments };
    if crate::http::value_contains_nul(arguments) {
        return Err(crate::http::nul_refused());
    }
    // Cùng trần số phần tử mảng / khoá object như thân REST của cùng kiểu (`Validate::MAX_ITEMS`).
    crate::http::check_items(arguments, I::MAX_ITEMS)?;
    // `&Value` là `Deserializer` nên đọc không phải chép cây giá trị; bị từ chối thì dựng lỗi như REST.
    let input =
        I::deserialize(arguments).map_err(|_| crate::http::arguments_error::<I>(arguments))?;
    crate::http::Validate::check(&input)?;
    Ok(input)
}

/// A typed tool body: reads the arguments as `I`, validates, calls `handler`, converts the result to JSON.
pub(super) struct Typed<I, F> {
    handler: F,
    // `PhantomData<fn() -> I>`: nhớ kiểu `I` mà không giữ giá trị nào của nó, và không
    // bắt `I` phải `Sync` để cả struct `Sync`.
    input: PhantomData<fn() -> I>,
}

impl<I, F> Typed<I, F> {
    pub(super) fn new(handler: F) -> Self {
        Typed { handler, input: PhantomData }
    }
}

#[async_trait::async_trait]
impl<I, O, F, Fut> ToolHandler for Typed<I, F>
where
    I: DeserializeOwned + crate::http::Validate + crate::http::Schema + Send + 'static,
    O: Serialize + Send + 'static,
    F: Fn(TenantContext, Principal, I) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<O, Error>> + Send + 'static,
{
    fn check(&self, arguments: &Value) -> Result<(), Error> {
        read_arguments::<I>(arguments).map(drop)
    }

    async fn call(
        &self,
        tenant: TenantContext,
        principal: Principal,
        arguments: Value,
    ) -> Result<Value, Error> {
        let input: I = read_arguments(&arguments)?;
        let output = (self.handler)(tenant, principal, input).await?;
        serde_json::to_value(output).map_err(Error::internal)
    }
}
