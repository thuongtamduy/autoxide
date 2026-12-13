- Kernel MCP: `Tool::or_requires` can be called more than once, so a tool accepts the same list of
  alternative permissions as its REST endpoint (`Tool::alternatives`, `Tool::permissions`); `tools/list`
  names every one of them. `notifications.get_notification_branding` now accepts
  `notifications.templates.manage` too, like `GET /api/v1/notifications/branding`.
- Kernel MCP: `autoxide_kernel::mcp::language()` is public, so a module's tool answers in the language of
  the caller (`Accept-Language`), as REST does. The `auth` tools `create_role`, `replace_role` and
  `list_permissions` use it.
