- `cargo autoxide upgrade [<dir>]` moves a module repository written against 0.21 to the 1.0 contract: it rewrites
  library paths to the kernel's (`utoipa`, `axum`, `validator`, `async-trait`, `jiff`, the paths that moved to
  `unstable::`), `#[utoipa::path]` to `#[endpoint]`, the `utoipa_axum` router to `routes![…]`, the old
  `StartContext` getters and registrations, test responses and `Cargo.toml` dependencies, and lists every place left
  to change by hand with the section of the new guide `docs/UPGRADING-1.0.md` that explains it (`--dry-run` to only
  look; it refuses a dirty git tree unless `--allow-dirty`).
