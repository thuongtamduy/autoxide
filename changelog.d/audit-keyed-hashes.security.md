- Audit: fields an event declares `hashed` (an invited person's email, a verified phone number) are stored as a
  per-tenant keyed hash (`hmac:<hex>`, HMAC-SHA256) instead of SHA-256. The data upgrade `u0003_unkeyed_hashes` removes
  the data of entries an older version wrote with SHA-256; the hash chain stays checkable.
