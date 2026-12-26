- Module `privacy`: staff cannot record a request, a birth date or a legal representative for a deleted account
  (`404 privacy.subject_not_found`). What a person, staff or a withdrawal link records while the account is being deleted is
  cleaned up by a job of the same transaction, so the caller never gets an error for something that was recorded.
