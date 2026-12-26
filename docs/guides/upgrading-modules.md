# Moving your module to a newer Autoxide

For a module in its own repository ([Writing a module](../MODULE_GUIDE.md#a-module-in-its-own-repository)). Running
the new server: [`OPERATIONS.md`](../OPERATIONS.md#upgrading-and-rolling-back).

## What can change

Your module compiles against the module contract ([COMPATIBILITY.md](../COMPATIBILITY.md#rust-api-for-modules)).
While the version is `0.x` it may break in any release; from `1.x` only in a major release, after a `#[deprecated]`
minor. The experimental tier (`autoxide_kernel::unstable`, feature `unstable`) may change in any minor. Libraries
under the kernel (`sea-orm`, `axum`, `utoipa`…) are not part of the contract.

## Step by step

1. **Read `CHANGELOG.md`** for every release in between. Rust breaks are under `### Breaking (Rust)`, one line per
   item:

   ```text
   - `autoxide-kernel` — pub method removed or renamed (`inherent_method_missing`): `IfMatch::from_value` (was in `crates/kernel/src/version.rs:91`).
   ```

   Configuration, REST, events and database changes are under **Changed** and **Removed**.
2. **Change the tag** of `autoxide`, `autoxide-kernel` and `autoxide-testkit` together in the workspace `Cargo.toml`.
3. **Build** (`cargo clippy --workspace --all-targets -- -D warnings`, the same command `check.sh` runs) and fix what the compiler reports (table below), deprecation warnings too.
4. **Check the rules** with the new release's command:
   `cargo install --git https://github.com/thuongtamduy/autoxide --tag v<new> autoxide-cli && cargo autoxide check`.
5. **Test on both databases** (`./check.sh`): defaults, checks and error codes can change without a compile error.
6. **Deploy**: `acme upgrade` backs up, migrates and checks in one command; `acme doctor` reports settings to review.

## Compiler errors and fixes

| Changelog rule | You see | Fix |
| --- | --- | --- |
| `…_missing` | `cannot find …`, `no method named …` | Use the replacement the changelog or `#[deprecated]` note names |
| `function_parameter_count_changed`, `…_changed`, `…_requires_…` | `takes 3 arguments but 2 were supplied`, `mismatched types` | Pass the new argument (usually an option struct or builder) |
| `trait_method_added` | `not all trait items implemented` | Implement the method as its documentation says |
| `enum_variant_added`, `…_field_added` | `non-exhaustive patterns`, `missing field` | Add the arm (or `_ =>`); build structs with their constructor |
| `auto_trait_impl_removed` | `cannot be sent between threads safely` | The type is no longer `Send`/`Sync`; follow the changelog |
| `…_now_doc_hidden`, `…_marked_non_exhaustive` | `private`, `cannot create non-exhaustive struct` | Use the replacement the changelog names |

A change missing from the changelog is a bug: open an issue with the compiler error and both versions.

## For contributors to the core

CI runs `cargo xtask semver` (`cargo-semver-checks`) on every pull request touching the contract; its summary gives a
**Fix:** per break. Keep changes compatible with `pub use new::Name as OldName;` or a `#[deprecated]` wrapper, a new
`foo_with(…)` next to the old function, a default body for a new trait method, `#[non_exhaustive]` on types that will
grow. While `0.x`, a break may ship with a `changelog.d` entry. Locally: `cargo xtask semver --changed origin/main`.
