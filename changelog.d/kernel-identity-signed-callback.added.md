- Kernel: `IdentityVerifier::verify_signed_callback(headers: &autoxide_kernel::http::Headers, body)` — an identity
  provider connector implements this instead of `verify_callback(&axum::http::HeaderMap, …)`, which stays (its default
  calls the new one). Callers verify through `autoxide_kernel::identity::verify_identity_callback`, so a connector that
  implements only the old function keeps working (D-20261129-webhook-headers).
