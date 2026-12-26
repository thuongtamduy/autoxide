- `autoxide_kernel::version::{text, expected, require}` (the `version` field of an answer, the `version` parameter of a tool, the
  check of a locked row) are part of the stable contract. They moved from `autoxide_kernel::unstable::version`, which keeps
  only `Precondition`: change the path.
