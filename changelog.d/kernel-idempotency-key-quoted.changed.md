- Kernel: `Idempotency-Key` also accepts the quoted Structured Field string form of the IETF draft
  (`Idempotency-Key: "abc"`), the same key as `abc`; a malformed quoted value is `400 idempotency_key_invalid`.
