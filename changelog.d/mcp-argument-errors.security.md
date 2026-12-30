- Arguments of an MCP tool that cannot be read (wrong type, missing or unknown field) are now answered like the same
  REST body: `invalid_body`, one entry in `errors` per field, instead of `validation_failed` on `arguments`.
- An `invalid_body` or `too_many_items` answer (REST and MCP) no longer repeats anything that was sent: no value in
  `detail` or `errors`, and a key that does not look like a field name appears as `*`. The same holds for the unknown
  argument names of `prompts/get`, and for the path in an `invalid_json` message. A body that is valid JSON but does
  not fit the type (an extra item in a fixed-length array, a negative number for an unsigned 128-bit field, a text key
  in a map keyed by numbers) is now `invalid_body` (422), no longer `invalid_json` (400).
