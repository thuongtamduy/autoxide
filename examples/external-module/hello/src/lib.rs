//! Module `hello`: the smallest module that runs — one public endpoint, no table, no permission.
//! Grow it one part at a time with the recipes in `docs/guides/module-recipes.md`.

use autoxide_kernel::error::Error;
use autoxide_kernel::http::{Schema, endpoint};
use autoxide_kernel::module::{Manifest, Module, StartContext};
use autoxide_kernel::response::Data;
use autoxide_kernel::routes;
use serde::Serialize;

#[cfg(test)]
mod tests;

/// The `hello` module, for a binary to register: `Autoxide::new().module(acme_hello::module)`.
pub fn module() -> impl Module {
    HelloModule
}

struct HelloModule;

impl Module for HelloModule {
    // The name is the prefix of everything the module owns: routes (`/api/v1/hello`), tables, permissions.
    fn manifest(&self) -> Manifest {
        Manifest::new("hello", "Greets the caller: the smallest module that runs.")
    }

    fn start(&mut self, context: &mut StartContext<'_>) -> Result<(), Error> {
        context.routes(routes![greet])
    }
}

/// A greeting.
#[derive(Debug, Serialize, Schema)]
struct Greeting {
    #[schema(example = "Welcome to Autoxide!")]
    message: String,
}

/// Greet the caller. No sign-in needed.
#[endpoint(
    get,
    path = "/",
    public,
    responses((status = 200, description = "A greeting.", body = Data<Greeting>))
)]
async fn greet() -> Data<Greeting> {
    Data { data: Greeting { message: "Welcome to Autoxide!".to_owned() } }
}
