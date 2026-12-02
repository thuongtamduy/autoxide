- **Breaking:** `GET /api/v1/content/entries` and the MCP tool `content.list` return entries without
  their `body` (schema `EntrySummaryResponse`; every other field is unchanged). Read the body with
  `GET /api/v1/content/entries/{id}` or `content.get`. A page of 50 posts was about 54 KB.
