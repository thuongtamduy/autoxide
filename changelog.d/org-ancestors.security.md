- Module `organizations`: `GET /units/{id}/ancestors` and the MCP tool `list_unit_ancestors` returned every field of
  each unit above, so someone allowed to read one department saw the details (code, status, status reason, timestamps)
  of all its parents. They now return only `id`, `name` and `unit_type` of each parent (enough for a path such as
  "Company › Branch › Department"); read a unit itself for the rest.
