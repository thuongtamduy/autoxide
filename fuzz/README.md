# Fuzzing

[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) (libFuzzer) targets for code reading untrusted input: arbitrary
bytes go to a parser, which fails on a panic, overflow or hang. Own Cargo workspace, because libFuzzer needs nightly.

| Target          | Fuzzes                                                                          |
| --------------- | ------------------------------------------------------------------------------- |
| `page_query`    | `limit`, `cursor`, `order`, `count` of every list endpoint (pagination cursors) |
| `tenant_hint`   | The `Host` and `Autoxide-Tenant` headers that select a tenant                   |
| `search_query`  | The search-box query language (`is:`, `-word`, comparisons, quoted phrases)     |
| `currency`      | ISO 4217 currency codes                                                         |
| `timestamp`     | RFC 3339 timestamps and clock times                                             |

Not covered yet: the `Idempotency-Key` header and JSON bodies (private functions of the HTTP layer, exercised by its
property tests; they become targets once that parsing is public).

## Run

```bash
rustup toolchain install nightly --profile minimal
cargo install cargo-fuzz --locked
cd fuzz
cargo +nightly fuzz run page_query -- -max_total_time=60
cargo +nightly fuzz list          # all targets
```

- A prebuilt cargo-fuzz (`cargo binstall`, CI install actions) is a static musl build and targets musl, where the
  sanitizer cannot link: pass `--target x86_64-unknown-linux-gnu` (or your host triple) to `build` and `run`.
- A crash is saved under `fuzz/artifacts/<target>/`. Reproduce with `cargo +nightly fuzz run <target> <file>`, copy the
  input into a unit test next to the function, fix the bug, keep the test.
- CI runs every target weekly (`.github/workflows/fuzz.yml`) and opens an issue on failure.

## Add a target

1. Pick a function taking untrusted input that is **public** (`pub` in `autoxide-kernel` or a module's `api`).
2. Add `fuzz/fuzz_targets/<name>.rs` (copy a small one) and a `[[bin]]` entry in `fuzz/Cargo.toml`.
3. Add the name to `matrix.target` in `.github/workflows/fuzz.yml` and to the table above.
