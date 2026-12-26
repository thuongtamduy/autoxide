- `cargo autoxide check` compares the REST operations of your module with its MCP tools (`mcp-parity`, the rule of the core): a
  tool for every operation, the same permissions, `version` where REST takes `If-Match`. It builds the server of your
  workspace for that (`--no-build` skips it). Declare other names in `mcp-parity-pairs.txt` and deliberate gaps in
  `mcp-parity-allow.txt`, next to the module's `Cargo.toml`.
