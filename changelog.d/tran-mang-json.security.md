- Every JSON array (items) and object (keys) in a request body read by the kernel (`ValidJson`) and in MCP tool
  arguments now holds at most 1000, nested ones counted one by one; over it the answer is `422` with code
  `too_many_items`, naming the array or object in `errors`. An input type that needs more declares
  `#[validate(max_items = N)]`; its OpenAPI operation shows `x-max-items: N`, and each MCP tool's `inputSchema`
  shows the cap as `maxItems` / `maxProperties`.
