- A JSON body with several fields of the wrong shape (missing, wrong type or format, unknown) answers one
  `422 invalid_body` that lists every such field in `errors[]` (`code` `required` or `invalid`; the unknown fields of
  an object in one entry; at most 50 entries, then one `more_errors` entry), instead of only the first one. Value
  rules (`validation_failed`) are still checked once the body has the right shape. Rust: the type read by
  `ValidJson<T>` must also derive `Schema` (it already does when it is an endpoint's `request_body`).
