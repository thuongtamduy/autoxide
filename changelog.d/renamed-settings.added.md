- A renamed setting keeps working under its old name: the value is used, `autoxide serve` logs a
  warning naming the new name, `autoxide config` and `autoxide doctor` (`renamed_settings`) show it,
  and `.env.example` lists the old name. When both names are set the new one wins, and a different
  value under the old name is reported. Warnings never print the value. Module authors rename a
  setting with `Setting::renamed_from(&["OLD_NAME"])`.
