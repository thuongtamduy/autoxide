- `cargo autoxide check`: a `Cargo.lock` that does not match the workspace (for example one copied from the
  core) is reported as `[cargo-lock]`, with the fix (`cargo update --workspace`), instead of a misleading
  `[compile-alone]` failure.
- `cargo autoxide new`: the generated `check.sh` copies the core's `Cargo.lock` only inside a checkout of the
  Autoxide repository, so it never overwrites your own lock file, and the generated `.gitignore` no longer
  ignores `Cargo.lock` (commit it).
- `docs/error-codes.md`: every HTTP status linked from the table has its own entry (405, 406, 408, 411, 414, 431,
  501, 504), and every code has a message.
- The fallback "Release image" workflow tags the highest stable release `latest`, like the `Release` workflow.
- Documentation: the bulk import guide says which module provides an importer and how to try it, and other
  fixes found by a first-time user (MCP key variable, migration count and time, broken links).
