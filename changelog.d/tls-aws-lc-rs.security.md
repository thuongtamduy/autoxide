- TLS now uses rustls with the `aws-lc-rs` crypto provider everywhere (HTTP client, SMTP, database driver), the only
  provider in the build. Outgoing connections offer the post-quantum hybrid key exchange X25519MLKEM768 first and
  fall back to X25519, P-384 and P-256.
