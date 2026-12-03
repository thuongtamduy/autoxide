- MCP `tasks/get`: the result of a finished background task carries `_meta` `autoxide/untrusted` and the note for
  the model, like the status tool's own `tools/call` result; a failed task marks the end-user text in the state
  shown in its error.
