- Sharing a record: the refusals that ask to send the request again (409 `kernel.share_access_ended`, `kernel.share_busy`)
  are no longer kept for the `Idempotency-Key`. Sending again with the same key shares the record with the access held
  then, over REST and MCP.
