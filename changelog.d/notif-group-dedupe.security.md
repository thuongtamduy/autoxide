- Module `notifications`: a group send's `dedupe_key` is now unique per kind and group (permission or
  `members`, unit, `include_inherited`, `include_below`). Before, the same kind and key sent to another group
  answered `queued: false` and sent nothing, which told the caller that someone had used that key for some group.
  Repeating, after upgrading from 0.0.7, exactly a group send made with 0.0.7 sends it to the group once more.
