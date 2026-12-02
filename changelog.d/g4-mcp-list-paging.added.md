- MCP: `tools/list`, `resources/list` and `prompts/list` are paginated with an opaque `cursor` /
  `nextCursor` (500 items a page, so clients that read only the first page still see every tool of a
  full installation); an unknown cursor is refused with `-32602`.
