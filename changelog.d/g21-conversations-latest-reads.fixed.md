- Module `conversations`: commands and jobs decide on the latest committed rows instead of a lagging read replica. A
  customer's repeated call-back request with the same `client_id` returns the request just made (it no longer uses up
  another call or answers 409). A request just made can be cancelled at once. "Talk to a person" marks the
  conversation as waiting again after an agent replied. A conversation just closed takes no call-back request, call or
  hand-off. A former assignee can no longer mark it read or show "typing". Voice notifications and recordings that
  arrived a moment ago are processed and fetched instead of being skipped for good.
