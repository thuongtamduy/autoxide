- Kernel: `IdentityVerifier::verify_callback` takes `headers: &autoxide_kernel::http::Headers` instead of
  `&axum::http::HeaderMap`. Read a header with `headers.get("x-signature")` (case-insensitive, `None` when absent or
  not visible ASCII) — D-20261201-identity-callback-headers.
