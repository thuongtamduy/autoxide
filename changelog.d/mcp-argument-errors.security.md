- Arguments of an MCP tool that cannot be read (wrong type, missing or unknown field) are now answered like the same
  REST body: `invalid_body`, one entry in `errors` per field, instead of `validation_failed` on `arguments`.
- An `invalid_body` or `too_many_items` answer (REST and MCP) no longer repeats anything that was sent: no value in
  `detail` or `errors`, and a key that does not look like a field name appears as `*`.
