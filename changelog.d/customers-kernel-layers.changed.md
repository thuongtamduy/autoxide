- Kernel: `OrgTree::subtree` gives the `db` layer's condition "in this branch of the organization tree" (it carries
  the tenant; another tenant's handle refuses it); `contains` / `starts_with` (ignoring case) now also take a
  nullable text column, through the same `Text` bound as `contains_verbatim` (`NULL` never matches).
