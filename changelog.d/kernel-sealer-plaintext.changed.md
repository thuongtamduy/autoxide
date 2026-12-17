- Kernel: `Sealer::open` returns `secret::Plaintext` (wiped from memory when dropped, read through `Deref` as `&[u8]`
  or `as_bytes()`) instead of `zeroize::Zeroizing<Vec<u8>>`, so the `zeroize` library is no longer part of the
  stable API.
