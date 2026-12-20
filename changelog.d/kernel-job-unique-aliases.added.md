- Kernel: `EnqueueOptions::unique_aliases` — other spellings of a job's dedupe key that also count as taken, e.g. the
  key made with a root key since rotated, so work queued before a rotation is not queued again after it.
