- Kernel: global search is a stable contract, `autoxide_kernel::find` (`FinderSource`, `Found`, `SearchQuery`…);
  `autoxide_kernel::unstable::find` is gone. A source implements one function,
  `find(&self, scope: &CallerScope<'_>, query: &SearchQuery)`, instead of `find` and `find_query`; filter with
  `scope.filter(org, owner)`. `scoped()` is gone (the permission tells), and `Found::new(id, title)` takes the screen from
  `.screen(…)`.
- `GET /api/v1/kernel/find` and `kernel.find_records`: `scope` is `subtree` (the default with `org_id`) or `unit`;
  `accessible` and `node` are gone — omit `org_id` to search every unit you may see. While `q` filters by a field, types
  without that field are left out instead of returned unfiltered. A value may hold spaces: `status:"in review"`. `screen` of
  a record may be `null`.
