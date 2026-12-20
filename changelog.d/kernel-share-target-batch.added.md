- Kernel (unstable): `ShareTarget::targets` returns the unit and owner of many records at once. The offline sync feed
  uses it for callers with a unit fence; override it with one query (the default asks `target` per record).
