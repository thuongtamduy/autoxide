- MCP: a tool declared with `Tool::requires_approval_over_mcp` makes every MCP call wait for a person's approval, whoever
  is signed in, and asks for it itself: the first call answers `kernel.approval_pending` with the request, and the same
  call runs once after a person approved it outside MCP. Arguments that are not valid are refused before anyone is asked.
  Tools that do not declare it work as before (`docs/guides/mcp.md`).
