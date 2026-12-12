- The hash that binds an approved command to its body is now keyed with the server key (HMAC), so a copy of the
  database does not let anyone guess a body, such as a password, offline. Approval requests waiting when upgrading
  no longer match: the agent sends the command again for a new request.
