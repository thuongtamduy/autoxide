- Kernel: `IdentityVerifier::verify_signed_callback(headers: &autoxide_kernel::http::Headers, body)` — the one
  method an identity provider connector implements to check a callback's signature; it has no default.
  Callers verify through `autoxide_kernel::identity::verify_identity_callback`.
