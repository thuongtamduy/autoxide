- Module `auth`: an approval request shows the name of the account next to `user_id` / `user_ids` (with its email for
  readers with `auth.read_personal`) and the role name next to `role_id` / `role_ids`, to readers allowed to see them.
  Passkey and two-step setup request fields that carry secrets are marked `writeOnly` in the OpenAPI document.
