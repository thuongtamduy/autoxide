- `cargo autoxide new`: the generated workspace builds every library, the core included, without
  optimization, and `check.sh` also builds the server. The first `./check.sh` plus the first
  `cargo run` of a new module went from about 18 to about 11 minutes on 4 cores, and `cargo run` no
  longer compiles the core a second time; the example's tests take 3.0 s instead of 1.7 s.
