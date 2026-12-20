- TLS now uses rustls with the `aws-lc-rs` crypto provider everywhere (HTTP client, SMTP, database driver), the only
  provider in the build. Outgoing connections offer the post-quantum hybrid key exchange X25519MLKEM768 first, then
  the classical groups P-384, X25519 and P-256.
