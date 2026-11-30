- Kernel: `PublicCache::revalidate(body)` answers a public read whose content can change at any time with
  `Cache-Control: public, no-cache` (and an optional `ETag` via `with_etag`); the cache layer turns it into the
  configured CDN policy for anonymous requests. `PublicCache::new(body, max_age)` is unchanged.
