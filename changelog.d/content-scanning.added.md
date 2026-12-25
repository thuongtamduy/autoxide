- Content scanning (experimental, `autoxide_kernel::unstable::content`): a module declares which input fields a content
  scanner may read, on this server only or also by an outside AI service, and which never; an undeclared field is never read.
  A scanner module reads current content by id, walks through everything already saved, learns what changed from the existing
  events, and returns its verdict to the module that owns the record. The server itself still calls no AI service. Guide:
  `docs/guides/content-scanning.md`.
- `GET /api/v1/kernel/modules` and the MCP tools `kernel.list_modules` / `kernel.get_module` show the declaration of each module
  in `content`, with the reason for the inputs that are never read.
- Test kit (feature `unstable`): `TestApp::undeclared_content` and `TestApp::unloaded_content` check the declaration of a module
  against its OpenAPI document and its data; `TestApp::left_of_person` lists the columns where a module still keeps the id
  of a person.
