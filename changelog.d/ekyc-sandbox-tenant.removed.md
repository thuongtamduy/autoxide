- Kernel: `autoxide_kernel::identity::verify_identity_callback`. Call `IdentityVerifier::verify_signed_callback`
  directly; it still verifies the signature over the raw body.
