- Module `organizations`: per-unit setting values saved under a setting's old name (`OrgSetting::renamed_from`) are read
  under the new name at once and moved by the hourly job `organizations.move_renamed_settings`; a value already set
  under the new name is kept, and a value that does not convert stays under the old name with a warning in the log.
  Migration `m0004_jobs` adds the module's job table.
