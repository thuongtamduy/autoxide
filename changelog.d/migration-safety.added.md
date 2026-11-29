- `cargo xtask check` has a `migration-safety` rule: a migration not released yet may not drop or rename a table or
  column, or add a NOT NULL column without a default, unless the line is marked
  `// migration-safety: <why>` as the contract step of an expand–contract change.
