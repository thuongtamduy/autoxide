- **Breaking for module authors:** `ResourceResolver` has one required function, `resolve(tenant, caller, ids, language)`, which
  returns the records the caller may know of. It replaces `resolve` without a caller, `resolve_many` and `resolve_many_for`, whose
  default named every record to everyone. `Resource` and `ResourceResolver` moved from `autoxide_kernel::unstable::resource` to
  `autoxide_kernel::resource`; `ResourceDirectory::resolve` replaces its `resolve` and `resolve_many_for`.
  `RecordHistory::history_page` takes the names of the events to leave out.
- `GET /api/v1/kernel/records/{kind}/{id}/activity` and the tool `kernel.get_record_activity` answer
  `404 kernel.record_not_found` for a record its module does not name to the caller, even when they may read the rest of the
  module, and show who shared the record (`kernel.share_granted`, `kernel.share_revoked`) only to callers who may list its
  shares. Who read the record's sensitive data (`kernel.sensitive_data_read`) is no longer shown there, only in the audit log.
