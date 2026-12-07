- Kernel: `IdentityVerifier::verify_signed_callback(tenant, headers: &autoxide_kernel::http::Headers, body)` — the
  one method an identity provider connector implements to check a callback's signature for the receiving tenant;
  it has no default. Callers call it directly.
