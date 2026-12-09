- `autoxide tenant settings prune [--dry-run]` lists, then removes, tenant settings no module declares any
  more (a removed module, a renamed setting), secrets included, in every tenant; settings of a module that is
  only turned off are kept. Each removal is recorded as `kernel.setting_changed` (audit log). `autoxide doctor`
  warns when there are some.
