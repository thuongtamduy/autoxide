- Kernel data layer: `TagIndex::cond` and `CustomFields::cond` (both under `autoxide_kernel::unstable`) filter a list of
  records of the `db` layer by internal tags or by a custom field (`cf.<key>=<operator>:<value>`), returning a
  `db::Cond`. They match the SeaORM `condition` functions row for row; the subquery reads only the given tenant's
  index, and a query of another tenant's handle refuses the condition.
