- Module `privacy`: staff cannot record a request for a deleted account (`404 privacy.subject_not_found`). An answer or a
  request recorded while the account is being deleted is cleaned up by a job of the same transaction, so the caller never gets
  an error for something that was recorded.
