- Module `organizations`: a unit can have a postal address (`address` on `POST /api/v1/organizations/units` and
  `PATCH …/units/{id}`, `remove_address: true` to remove it, same on the MCP tools), checked against the official
  administrative units of the `address` module; without that module the server answers
  `422 organizations.address_unsupported`. Migration `m0003_unit_address`.
