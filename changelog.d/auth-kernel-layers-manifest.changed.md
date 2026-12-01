- `auth`: the module is declared with `Module::manifest` and registers its endpoints, tools, jobs, doctor checks and
  hooks on `StartContext`; it no longer depends on SeaORM, axum, utoipa, validator, jiff or async-trait directly. No
  change to the API, error codes, permissions or schema.
