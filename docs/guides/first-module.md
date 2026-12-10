# Your first module

The smallest module that runs: one public endpoint, no table, no permission — under 50 lines of Rust.
Start here, see it answer, then add one part at a time with the [recipes](module-recipes.md).

Vietnamese: [`first-module.vi.md`](first-module.vi.md).

## 1. Generate it

In a checkout of this repository:

```bash
cargo xtask new-module --minimal greetings
cargo test -p autoxide-greetings      # starts a real server with the module and calls the endpoint
```

You get `modules/greetings`: `Cargo.toml`, `src/lib.rs` and `src/tests.rs`. The template is
[`examples/external-module/hello`](../../examples/external-module/hello/src/lib.rs); every build compiles, lints and
tests it, so what you generate is known to work.

## 2. Read it

`src/lib.rs` has three parts:

- `pub fn module()` — what the server registers. A module crate shows only this and `pub mod api` to the outside.
- `impl Module` — `manifest` declares what is fixed (the name `greetings`, the prefix of everything the module owns:
  routes under `/api/v1/greetings`, tables `greetings_…`, permissions `greetings.…`); `start` registers what needs
  running code, here the routes.
- One handler with `#[endpoint(…)]`: its `///` lines and each `description` go into the OpenAPI document, so a person
  or an AI agent can call it without reading the code. `public` says no sign-in is needed.

## 3. Run it in the server

Register the module in three places (the generator prints the lines):

```toml
# Cargo.toml (root), [workspace.dependencies]
autoxide-greetings = { path = "modules/greetings", version = "=<workspace version>" }
# crates/app/Cargo.toml, [dependencies]
autoxide-greetings.workspace = true
```

```rust
// crates/app/src/modules.rs
Box::new(autoxide_greetings::module()),
```

Then `cargo run -p autoxide -- demo` and open `http://127.0.0.1:8080/api/v1/greetings`; the endpoint is also in the
API reference at `/api/docs`. Run `./gate.sh --quick` before you commit.

## 4. Grow it

Add a field, a list, a permission, a background job or an MCP tool: [module recipes](module-recipes.md). The full
contract is in [`docs/MODULE_GUIDE.md`](../MODULE_GUIDE.md); a module in your own repository instead of this one:
[writing-a-module.md](writing-a-module.md).
