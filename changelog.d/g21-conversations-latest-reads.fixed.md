- Module `conversations`: commands and jobs decide on the latest committed rows instead of a lagging read replica. A
  customer's repeated call-back request with the same `client_id` returns the request just made (it no longer uses up
  another call or answers 409). A request just made can be cancelled at once. "Talk to a person" marks the
  conversation as waiting again after an agent replied. A conversation just closed takes no call-back request, call or
  hand-off. A former assignee can no longer mark it read or show "typing". Voice notifications and recordings that
  arrived a moment ago are processed and fetched instead of being skipped for good.
- Module `conversations`, more commands and jobs that read a lagging replica:
  - Sending a message again with the same `client_id` right after the first returns that message instead of 500.
  - Writing to a conversation just opened adds to it instead of 404, and writing after closing one opens a new one
    instead of 409.
  - A message just sent can be recalled or reported at once.
  - A customer just blocked cannot send another message.
  - A conversation just opened can be assigned at once.
  - A report just resolved is not resolved a second time.
  - Auto-replies answer a question just asked, and never land after a reply an agent sent meanwhile.
  - Calling a customer back returns the call just placed instead of 404.
  - Deleting an account right after a call erases its recordings.
  - Erasing a tenant deletes recordings the voice provider has just reported.
  - A rotated voice webhook token stops working at once.
  - Phone-line changes apply to the next call; setting a line twice in a row no longer fails.
  - Unread notifications and call-back expiry see the latest rows.
- Module `conversations`: two call-back requests sent at the same time with the same `client_id` cost one call of
  `AUTOXIDE_CONVERSATIONS_CALLS_PER_DAY`, not two; a request that creates nothing gives its call back.
- Module `conversations`: an automatic reply no longer lands after an agent's reply sent at the same moment
  (Postgres): sending a message locks the conversation before adding the message.
- Module `conversations`: the recording of an account deleted while its call was fetched, or still going on, is no
  longer kept. A copy fetched meanwhile is deleted from the file store; a recording that arrives later is deleted at
  the voice provider without being fetched.
- Module `conversations`: a call-back request that fails after counting the customer's daily calls gives the call
  back.
