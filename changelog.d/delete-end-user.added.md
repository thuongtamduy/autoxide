- Staff delete an end user's account when the person asks: `DELETE /api/v1/auth/end-users/{id}` and MCP tool
  `auth.delete_end_user`. Permission `auth.end_users.manage` now includes deletion, when held for the
  whole tenant; a recent sign-in is required.
