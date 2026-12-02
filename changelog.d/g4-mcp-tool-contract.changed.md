- MCP: every tool in `tools/list` now has a `title`, an `outputSchema` generated from the type it returns
  (the REST envelope, child types under `$defs`) and all four hints (`readOnlyHint`, `destructiveHint`,
  `idempotentHint`, `openWorldHint`, `false` written out). A failed call (`isError: true`) no longer
  carries `structuredContent`: the error body (`code`, `message`, `errors`) is the JSON text of its
  content block. `docs/mcp-tools.json` carries the same title, hints and result schema.
- Tool `kernel.navigation` returns the navigation under `data` once, like REST (it was `data.data`).
