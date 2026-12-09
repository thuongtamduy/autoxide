- The kernel migration `k0013_drop_retired_tables` drops the tables of the removed features
  (`kernel_sequences`, `kernel_reason_codes`, `kernel_tags`, `kernel_record_tags`,
  `kernel_text_overrides`, `kernel_custom_fields`) and the columns `kernel_job_runs.file_*` and
  `kernel_sandbox_links.promoted_*`; `notifications` migration `m0015_drop_zns` cancels waiting ZNS
  messages, deletes ZNS preferences and templates and drops `zns_template_id`. Both are irreversible:
  `autoxide rollback` stops before them; restore the backup taken before the upgrade instead.
- Roles and API keys that still list `kernel.tags.manage`, `kernel.reasons.manage`,
  `kernel.texts.manage` or `kernel.custom_fields.manage` must drop them before they can be saved again;
  the tenant setting `kernel.tags.restricted` is no longer read.
