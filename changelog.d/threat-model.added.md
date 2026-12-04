- Threat model of the core brought up to date with the code (`docs/THREAT_MODEL.md`, Vietnamese in
  `docs/THREAT_MODEL.vi.md`): nine trust boundaries with a data-flow diagram, including GraphQL, the OAuth server
  for MCP clients, offline sync and tenant ↔ tenant isolation; a residual-risk level on every STRIDE row; the assets;
  what the operator must do; the medium risks still open; and where outside testers should look first.
