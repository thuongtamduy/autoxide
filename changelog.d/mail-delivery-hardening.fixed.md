- Module `mail`: a tenant with its own SMTP server (`mail.connection.smtp.url`) but no sender
  (`mail.connection.smtp.from`) no longer sends as the server's sender: its mail fails at once with
  `mail.sender_missing`, and the connection test says what to set.
- Module `mail`: connections to tenants' own SMTP servers are kept per tenant and dropped once stale, instead of being
  kept by URL (credentials included) for the life of the process.
- Module `mail`: addresses in an SMTP server's error reply are masked before the error reaches logs and the job's
  `last_error`.
