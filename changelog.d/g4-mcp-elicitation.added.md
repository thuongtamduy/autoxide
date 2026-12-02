- MCP elicitation (form mode, through the multi round-trip requests of the 2026-07-28 specification): a tool
  declares with `Tool::asks_for(fields, message)` the plain input fields a person should be asked for when
  a call leaves them out. A client that declares `elicitation` gets `resultType: "input_required"` with an
  `elicitation/create` form and calls again with the answer in `inputResponses`; a declined form ends with
  error `input_declined`. `notes.create_note` asks for a missing title.
