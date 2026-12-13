- Every JSON array in a request body read by the kernel (`ValidJson`) and in MCP tool arguments now holds at most
  1000 items, nested arrays counted one by one; over it the answer is `422` with code `too_many_items`, naming the
  array in `errors`. An input type that needs longer arrays declares `#[validate(max_items = N)]`, and its OpenAPI
  operation shows `x-max-items: N`.
