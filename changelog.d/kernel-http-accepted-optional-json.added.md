- Kernel HTTP: `response::AcceptedAt::new(path, data)` answers `202 Accepted` with a `Location` header (like
  `Created`, `path` relative to the API root); `Option<ValidJson<T>>` reads an optional JSON body (empty or
  whitespace gives `None`, anything else is read and checked exactly like `ValidJson`); `Deprecation::get`, `post`,
  `put`, `patch` and `delete` declare a deprecated endpoint without naming the `http` crate's `Method`.
