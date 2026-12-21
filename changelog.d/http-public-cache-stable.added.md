- `autoxide_kernel::http::PublicCache` (`public, no-cache` or `public, max-age`, with an `ETag`) and
  `autoxide_kernel::http::NoStore` are stable: a module can mark a public read for the kernel's cache / CDN layer, or
  keep a one-time secret out of caches, without the `unstable` feature. The `unstable::http` paths are gone.
