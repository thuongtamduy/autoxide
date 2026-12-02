- Module authors (breaking): `autoxide_kernel::http::Validate` is no longer implemented for every type that derives
  `validator::Validate`, and `Error` no longer converts from `validator::ValidationErrors`. Derive the kernel's
  `#[derive(Validate)]` (`autoxide_kernel::http::Validate`) with the same `#[validate(…)]` attributes; the errors are
  the same. The kernel no longer depends on `validator`.
