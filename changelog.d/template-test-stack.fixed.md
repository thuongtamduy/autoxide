- `cargo autoxide new`: the generated repository sets `RUST_MIN_STACK` (8 MiB) in `.cargo/config.toml`, like Autoxide's
  own; without it a test that sends several requests could abort with "has overflowed its stack". In a repository
  generated earlier, add `RUST_MIN_STACK = "8388608"` under `[env]` of that file.
