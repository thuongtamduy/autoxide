- Module `mail`: deleting a user account (`auth.user_deleted`) deletes the mail log entries and bounce records linked
  to it, also while the module is turned off; a spam complaint or manual suppression stays, unlinked from the account.
  A sender links a mail to the recipient's account with `Mail::to_user`; the personal data export lists linked mail
  and bounces even after the person changed their email, and shows every linked bounce record under `bounces`
  (was the single `bounce`).
