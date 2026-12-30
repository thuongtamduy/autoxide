- The content-scanning contract is part of the stable Rust API: `autoxide_kernel::content` (was
  `unstable::content`) and `Manifest::content(kinds, fields)` (was `Manifest::unstable(…).content`); the test kit's
  `TestApp::undeclared_content` and `unloaded_content` no longer need its feature `unstable`.
  `Manifest::content` now adds up over several calls; `Contents::outside` is now `outside_part`,
  `Contents::only_declared` is now `check_fields`, and `Contents::ids_after` takes its limit as `u64`.
