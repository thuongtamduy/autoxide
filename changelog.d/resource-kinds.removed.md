- **Breaking:** the tree of a record type, which no module used: the field `has_children` of
  `GET /api/v1/kernel/records/types` and of the tool `kernel.list_record_types`, and in Rust `ResourceResolver::has_children`,
  `children` and `ResourceRef`. Also the fields of `Resource` nobody read: `public`, `summary`, `locale`, `owner_user_ids` and
  `image`.
