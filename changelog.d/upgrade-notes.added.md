- The changelog has an **Upgrade notes** section, printed first, for what an operator must do when upgrading
  (fragments `changelog.d/<name>.upgrade.md`).
- Kernel: `Setting::renamed_from(old)` renames a setting without breaking an existing `.env`. The old name is still
  read when the new one is not set, with a warning: `autoxide serve` logs it, `autoxide doctor` reports
  `renamed_settings`, and `autoxide config` shows it. `SettingValue::rename_warning` gives the text.
