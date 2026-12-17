- `RelocateTable::copy_into` (experimental) no longer receives the kernel's target transaction: it runs after the
  kernel's own tables are committed, writes in batches through `RelocationContext::begin_target` (one short
  transaction each) and must be re-runnable; `before_copy` is removed. A new read-only `RelocateTable::check` runs before the kernel
  writes anything at the target, so a run refused there (for example a tampered audit chain) leaves the receiving
  tenant untouched. The `audit` module copies a tenant's audit log
  this way on a split / merge, so a large log no longer holds one long transaction, and a run that fails midway
  continues without copying an entry twice.
