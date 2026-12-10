- Module `notifications`: a message whose delivery kept failing with a temporary error stayed `queued` forever
  after its last attempt; it is now marked `failed` with the last error code.
