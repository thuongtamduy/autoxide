- Module `auth`: an approval request shows the name of the account next to `user_id` / `user_ids` (with its email for
  readers with `auth.read_personal`) and the role name next to `role_id` / `role_ids`, to readers allowed to see them.
  The password and confirmation-token fields of passkey and two-step setup requests are `writeOnly` in the OpenAPI
  document.
