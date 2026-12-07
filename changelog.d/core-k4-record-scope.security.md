- Kernel: notes, activity, usages and tags of a record (`/api/v1/kernel/records/…`, `/api/v1/kernel/tags/{id}/apply`)
  need the owning module's permission across the whole tenant (depth `tenant`, or `subtree` at the root unit) when
  that permission is scoped: the resource registry does not tell a record's unit, and a permission held only at
  some units no longer reaches records of other units. Testing a partner connection
  (`POST /api/v1/kernel/settings/{name}/test`, MCP `kernel.test_connection`) needs `kernel.settings.manage` at the
  root unit, like changing that setting. Turning a custom field back on (`PATCH active=true`) takes a slot of the
  plan's limit again; turning it off by `PATCH` gives the slot back. The interface text limit counts each key in
  each language.
