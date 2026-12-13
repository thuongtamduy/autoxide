- Module `notifications`: MCP tools for every remaining endpoint, with the same permission, input and paging as REST:
  `get_notification_message`, `send_platform_notice`, `count_my_unread_notifications`,
  `list_my_notification_preferences`, `set_my_notification_preferences`, `get_web_push_key`,
  `add_my_push_subscription`, `remove_my_push_subscription`, `add_my_device_token`, `remove_my_device_token`,
  `get_notification_template_draft`, `delete_notification_template_draft` (refuses an AI agent, like REST),
  `list_notification_template_versions`, `test_send_notification_template`, `get_notification_branding` (needs `notifications.templates.read` or `notifications.branding.manage`) and
  `set_notification_branding`. Publishing, unpublishing and rolling back a template stay REST only.
- Module `notifications`: the send log has an index for each of its filters (`status`, `kind`, `channel`, `user_id`)
  that matches its order (new migration `m0004_message_list_indexes`).
