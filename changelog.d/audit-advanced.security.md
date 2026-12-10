- Module `audit`: a payload field named like a secret (words such as `password`, `secret`, `token`,
  `otp`, `pin`, `credentials`, or pairs such as `api key`, `private key`, `recovery codes`, split at `_`,
  `-` and camelCase) is stored as `"[redacted]"`, so a module that puts a secret in an event by mistake
  does not leave it in the audit log.
