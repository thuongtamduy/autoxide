# Moving your module to a newer Autoxide

For people who write a module in their own repository ([guide](writing-a-module.md)) and want to build it on a
newer release of the core. It covers the Rust side: what changed in the API your module compiles against, and how
to adapt. Running the new server (backups, migrations, Docker Compose, Kubernetes) is in
[`docs/DEPLOY.md`](../DEPLOY.md).

Vietnamese: [`upgrading-modules.vi.md`](upgrading-modules.vi.md).

Coming from **0.21**? The contract was reshaped once before 1.0: follow
[`docs/UPGRADING-1.0.md`](../UPGRADING-1.0.md) and let `cargo autoxide upgrade` make the mechanical changes.

## What can change

Your module compiles against the **module contract**: `autoxide-kernel`, `autoxide-testkit`, `autoxide::Autoxide`
and the `api` of core and official modules ([`docs/COMPATIBILITY.md`](../COMPATIBILITY.md#rust-api-for-modules)).

- **Before 1.0**, a breaking change to it comes only in a minor release (`0.21` → `0.22`), never in a patch
  release. Each one is listed in the changelog.
- **From 1.0**, it comes only in a major release, and an item that goes away is `#[deprecated]` for at least one
  minor release first — the compiler warning names its replacement.
- The **experimental tier** (`autoxide_kernel::unstable::…`, Cargo feature `unstable`) may change in any minor
  release. If your module turns that feature on, read those changelog lines too.
- Libraries under the core (`sea-orm`, `axum`, `utoipa`, `sqlx`…) are not part of the contract: when one of them
  gets a new major version, only the kernel changes. If your module still names one directly, it has to follow the
  same major version as the core ([`writing-a-module.md`](writing-a-module.md#1-the-workspace)).

## Step by step

1. **Read the changelog** of every release between yours and the new one (`CHANGELOG.md`). Rust changes are under
   `### Breaking (Rust)`; each line names the crate, the rule that was broken, each changed item and the file it
   was in:

   ```text
   - `autoxide-kernel` — pub method removed or renamed (`inherent_method_missing`): `IfMatch::from_value` (was in `crates/kernel/src/version.rs:91`).
   ```

   Changes to configuration, REST, events and the database are under **Changed** and **Removed**.
2. **Change the tag** of the three core crates together in your workspace `Cargo.toml` (one kernel in the build,
   not two):

   ```toml
   [workspace.dependencies]
   autoxide = { git = "https://github.com/thuongtamduy/autoxide", tag = "vX.Y.Z" }
   autoxide-kernel = { git = "https://github.com/thuongtamduy/autoxide", tag = "vX.Y.Z" }
   autoxide-testkit = { git = "https://github.com/thuongtamduy/autoxide", tag = "vX.Y.Z" }
   ```

3. **Build** (`cargo check --all-targets`) and fix what the compiler reports, using the table below. Fix
   deprecation warnings now: the deprecated item disappears in a later release.
4. **Run the source rules** of the new release on your crate — rules are added between releases:

   ```bash
   cargo install --git https://github.com/thuongtamduy/autoxide --tag v<new version> autoxide-cli
   cargo autoxide check
   ```

   (the `cargo autoxide` command of the new release).
5. **Run your tests on both databases** (SQLite and PostgreSQL, `check.sh` of the generated workspace). Behaviour
   can change without a compile error: a new default, a stricter check, a new error code.
6. **Deploy** as for the official server: `autoxide upgrade` (or your binary's `upgrade`) backs up, migrates and
   checks the release in one command; `autoxide doctor` reports a newer release and settings to review
   ([`docs/DEPLOY.md`](../DEPLOY.md), "Update").

## What the compiler says, and the usual fix

| The changelog line says | What you see | What to do |
| --- | --- | --- |
| `…_missing`: removed or renamed | `cannot find …`, `no method named …` | Use the replacement the changelog (or the earlier `#[deprecated]` note) names; search the new release for the item's last path segment |
| `function_parameter_count_changed`, `…_changed`, `…_requires_…` | `this function takes 3 arguments but 2 were supplied`, `mismatched types` | Pass the new argument; most new parameters are an option struct or a builder with defaults |
| `trait_method_added` (a required method) | `not all trait items implemented` | Implement the new method; the trait's documentation says what it must do |
| `enum_variant_added`, `…_field_added` | `non-exhaustive patterns`, `missing field` | Add the match arm (or `_ =>`); build the struct with its constructor. Types the core marks `#[non_exhaustive]` never break this way |
| `auto_trait_impl_removed` | `… cannot be sent between threads safely` | The type is no longer `Send`/`Sync`: keep it out of shared state, or wrap it as the changelog says |
| `…_now_doc_hidden`, `…_marked_non_exhaustive` | `private`, `cannot create non-exhaustive struct` | The item is no longer for modules: use the replacement the changelog names |

If a change is not in the changelog, or the fix is not clear, open an issue with the compiler error and both
versions: a missing changelog line is a bug.

## For contributors to the core

Every pull request that touches the contract runs `cargo xtask semver` (`cargo-semver-checks`) in CI. Its job
summary lists each breaking change with the changed item, where it was, a **Fix:** and a link to the rule. The
usual ways to keep a change compatible:

- **Rename or move**: keep the old path with `pub use new::Name as OldName;` or a small wrapper marked
  `#[deprecated(note = "use … instead")]`.
- **New parameter**: add a new function (`foo_with(…)`) and keep the old one calling it with the default.
- **New required trait method**: give it a default body.
- **A type that will grow**: make it `#[non_exhaustive]` when it is introduced.

Before 1.0 a breaking change may still ship in a minor release; say it in a `changelog.d` entry so this guide's
step 1 has a line to read. To run the check on your machine: `cargo xtask semver --changed origin/main` (it needs
`cargo-semver-checks` and prints how to install it when it is missing; it builds the old release too, so it takes
a while).
