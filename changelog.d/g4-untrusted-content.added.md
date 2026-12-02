- Prompt injection defence: a successful MCP tool result whose output may hold text written by end users carries
  `_meta["autoxide/untrusted"]` (`{"paths": [...]}`, JSON Pointers with `*`) and a note for the model (a text block
  with `annotations.audience: ["assistant"]`); every free-text string property in OpenAPI carries
  `x-autoxide-untrusted: true`. New guide for agent authors: `docs/guides/untrusted-content.md`.
