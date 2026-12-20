- Organizations: moving a unit decides whether it needs a fresh sign-in (or the guarding permission) from the
  per-node settings as committed, read under the settings lock in the move's own transaction, instead of a
  cached or replica copy that could still miss a value just set on another server. Kernel:
  `SettingSystem::effective_in` resolves a per-node setting inside a write transaction.
