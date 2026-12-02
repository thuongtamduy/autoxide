- Module `content`: the old website menus are gone — `GET /api/v1/content/menus`, `GET`/`PUT
  /api/v1/content/menus/{key}`, `GET /api/v1/content/public/menus/{key}`, the event `content.menu_changed`, the
  trait `autoxide_content::api::LegacyMenus` with `LegacyMenu`, `LegacyMenuItem` and `LegacyTarget`, and the tables
  `content_menus` and `content_menu_items` (migration `m0037_drop_old_menus` drops them with their rows). Website
  menus are the `menus` module.
- Module `menus`: the import of the old `content` menus is gone — `POST /api/v1/menus/import-content`, the task
  `menus.import_content_menus` and the error code `menus.import_source_missing`.
- Module `notifications`: the old replacement texts are gone — `GET /api/v1/notifications/templates`, `PUT`/`DELETE
  /api/v1/notifications/templates/{kind}/{channel}/{locale}`, the event `notifications.template_deleted`, the error
  codes `notifications.template_not_found` and `notifications.template_invalid`, and the table
  `notifications_templates` (migration `m0012_drop_old_templates` drops it with its rows). Notifications use the
  published template of the draft / publish set, otherwise the default text; a ZNS template id comes only from the
  published template.
- Modules `ai` and `mail`: the former tenant setting names `ai.api_key`, `ai.model`, `mail.smtp_url` and `mail.from`
  are no longer accepted; use `ai.connection.text.api_key`, `ai.connection.text.model`, `mail.connection.smtp.url`
  and `mail.connection.smtp.from`. Values stored under a former name are no longer read.
- Kernel: `Setting::renamed_from`, `Setting::old_name`, `SettingValue::rename_warning` and
  `ConfigSource::get_setting` are gone (no setting used them); `.env.example` no longer has "Formerly" lines and
  `autoxide doctor` no longer has the `renamed_settings` check.
