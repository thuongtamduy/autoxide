- Module `esms`: a message sent without a reference no longer carries a `RequestId` shared by every such
  message; eSMS refused all of them after the first for 24 hours as duplicates, and the adapter reported
  them as sent.
