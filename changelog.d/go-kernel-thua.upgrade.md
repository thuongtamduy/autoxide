- The kernel migration `k0003_drop_retired_tables` drops the tables of the removed features
  (`kernel_sequences`, `kernel_reason_codes`, `kernel_tags`, `kernel_record_tags`,
  `kernel_text_overrides`, `kernel_custom_fields`) and the columns `kernel_job_runs.file_*` and
  `kernel_sandbox_links.promoted_*`; `notifications` migration `m0015_drop_zns` cancels waiting ZNS
  messages, deletes ZNS preferences and templates and drops `zns_template_id`. Rolling back recreates
  the tables and columns empty: their data does not come back.
