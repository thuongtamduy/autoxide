- Kernel: an MCP tool can need several permissions at once with `Tool::also_requires(permission)`, on top of the
  permission that opens it (`requires` / `or_requires`). Without every one the tool is not listed in `tools/list` and
  a call is refused (`permission_denied`, or `step_up_required` like REST). `docs/mcp-tools.json` and the module
  catalog show them as `also_requires`. Calling `Tool::requires` twice with different permissions is now a
  declaration error when the modules start (the second used to replace the first silently).
