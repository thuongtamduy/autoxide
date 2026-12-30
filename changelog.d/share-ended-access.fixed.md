- Sharing a record with the permissions of an activated role, at the moment that activation ends early, no longer leaves a
  share that lives until the planned end: the access is checked again when the share is stored (409
  `kernel.share_access_ended`).
