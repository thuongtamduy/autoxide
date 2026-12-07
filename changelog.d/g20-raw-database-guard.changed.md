- `cargo autoxide check` reads the module's `Cargo.toml` and applies the `dependency` and `wrapped-libraries` rules to
  it, checks that `[package.metadata.autoxide] module` matches `Manifest::new` (rule `module-name`), and builds each
  module on its own with `cargo check --lib` (rule `compile-alone`; skip with `--no-build`). The list of libraries a
  module must not depend on moved to `crates/cli/wrapped-libraries.txt` and now includes database drivers.
- Kernel (Rust): `StartContext::database()` is removed; a module reaches data through `tenant.db()`,
  `ControlPlane` or `TenantDirectory`. `#[derive(Record)]` refuses `module = "kernel"` in package metadata. The
  `tenant-context` rule reads tokens, so it also catches full paths, function references and renamed imports.
