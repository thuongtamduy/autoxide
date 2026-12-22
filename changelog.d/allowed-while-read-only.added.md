- `JobRegistration::allowed_while_read_only`, `Subscription::allowed_while_read_only` and
  `mcp::Tool::allowed_while_read_only`: work the law requires at any time runs while the tenant is read-only.
- `privacy::SUBJECT_ERASED`: the event a module without a dependency on `privacy` subscribes to.
