- Module `compliance`: fulfilling an `erasure` or `withdrawal` subject request for an email or phone number
  now withdraws every consent of that address (records and `compliance.consent_withdrawn` events) before
  emptying it: modules that ask the ledger before sending (newsletter, notifications) no longer get a "yes"
  for it. The address itself is gone from the ledger, so modules that keep their own copy (a newsletter
  subscriber, a form submission) are still searched and erased by hand. The ledger answers "latest change wins" for every
  key that covers the one asked: consent for all channels then a withdrawal for `email` alone means no
  email. Consent proof text is limited to 5000 characters and its version to 100. Asking for many people
  at once (`granted_many`) takes one query per kind instead of one per person.
- Module `forms`: the consent proof of a submission no longer keeps its own copy of the network
  fingerprint; it shows the submission's fingerprint, so `AUTOXIDE_FORMS_IP_RETENTION_DAYS` clears both.
  A migration strips the copies older submissions kept, once.
- Module `customers`: an order whose first event seen is already `completed` (an earlier event retried,
  or an order placed before the module was installed) now counts in total spent, earns points and
  qualifies a referral, once.
- Module `support`: changing status and priority in one `PATCH` keeps the minutes just spent waiting for
  the customer in the new resolve deadline. Auto-close no longer stalls behind more than 500 solved tickets
  that are not due yet. An automatic reply is not posted after staff already answered the message. Expired
  form nonces are deleted every hour.
- Module `newsletter`: a sign-up request that nobody confirms no longer erases an earlier unsubscribe: an
  import keeps the person unsubscribed, and when the request expires the subscription goes back to
  `unsubscribed` instead of being deleted. A late `compliance.consent_withdrawn` event no longer ends a
  subscription the person consented to again.
- Module `notifications`: the unsubscribe link of an advertising message stays the same on every delivery
  attempt, so the link in the mail actually sent keeps working; clicking an old link again after giving
  consent again withdraws it again, and clicking it while already withdrawn records nothing more.
- Module `comments`: replies of a rejected or spam top-level comment are no longer shown to the public
  through their own id or `/replies`.
- Module `customers`: a manual points adjustment sent twice at the same time applies once (it could
  remove the points twice); its `reference` belongs to the customer, so the same reference for another
  customer is that customer's own adjustment instead of being silently skipped.
