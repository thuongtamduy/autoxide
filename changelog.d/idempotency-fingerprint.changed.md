- The fingerprint an `Idempotency-Key` is stored with is now keyed with the server's root key. A request first sent
  before this upgrade, or before a root key rotation, and sent again after it with the same key gets
  `422 idempotency_key_reused` instead of its stored answer; it is never run twice.
