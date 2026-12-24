- An AI agent's command that waits for approval must send `If-Match` where the endpoint takes it (428
  `kernel.approval_version_required`), and the approval is for that version only: if the record changed, nothing is done
  and the answer is 412 `kernel.approval_outdated`.
- The audit log keeps the `reason` of event `kernel.approval_decided` as a hash only; read it on the request (30 days).
- Event `kernel.setting_changed` carries the old and new value (`before`, `after`), never those of a secret setting
  (`secret: true`); a webhook receives it only when its creator holds `kernel.settings.manage`. Modules read it as
  `tenancy::SettingChanged`.
