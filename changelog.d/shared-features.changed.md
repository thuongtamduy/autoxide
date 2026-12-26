- Modules in their own repository build faster: `cargo clippy -p <module> --all-targets`, `cargo test -p <module>` and
  `cargo autoxide check` now build the third-party libraries with the same features as a build of the whole workspace,
  so they reuse them. `cargo autoxide check` still compiles the kernel once more, without the features of the test kit.
