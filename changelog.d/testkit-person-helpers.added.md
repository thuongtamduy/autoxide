- Test kit, stable: `TestApp::export_personal_data`, `erase_personal_data` (delivers `auth.user_deleted` to every
  receiver), `export_subject_data`, `erase_subject_data`, `migrate_down` and `migrate_up` on the app's database, and
  `signed_in_long_ago` (a caller who must re-confirm before a sensitive action).
