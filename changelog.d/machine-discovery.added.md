- `GET /llms-full.txt`: `/llms.txt` plus every endpoint (permission, whether an AI agent's call waits for approval) and
  every MCP tool, in one text for agents. `GET /.well-known/api-catalog` (RFC 9727) links the OpenAPI document, the
  overview, the API reference, health and the MCP endpoint. `docs/arazzo.json` describes multi-step workflows (agent
  key, a command waiting for approval, handing a narrower token to a sub-agent) in Arazzo 1.0.1.
