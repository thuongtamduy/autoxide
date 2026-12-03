- CI now fails when an endpoint in `docs/openapi.json` or an MCP tool in `docs/mcp-tools.json` has no test that calls
  it successfully (`cargo xtask coverage-api --check`); the check runs on pushes to `main`, tags and manual runs.
