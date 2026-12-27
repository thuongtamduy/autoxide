- **The first night after the upgrade**: `privacy.forget_gone` now looks in every module, not only in `privacy`, for people whose
  account no longer exists in any tenant, and erases what those modules still hold about them. If you restored the main database
  from an old backup, or accounts are missing for another reason, bring them back before the job runs, or turn `privacy` off
  until you have.
- **Prometheus rules**: copy `deploy/prometheus/autoxide-alerts.yml` again; it has the new alert
  `AutoxidePersonalDataSweepIncomplete`.
