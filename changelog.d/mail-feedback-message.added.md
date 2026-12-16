- Module `mail`: the `Message-ID` of a sent mail names its tenant and mail, and provider feedback can name it
  (`message_id` in `POST /api/v1/mail/feedback` and `Feedback::message_id`): the bounce or complaint then reaches
  exactly that mail of that tenant, and is refused (`404 mail.message_not_found`) when that tenant did not send it to
  that address. A connector of the server's own SMTP provider, shared by every tenant, calls the new
  `MailFeedback::record_for_message`, which finds the tenant from the `Message-ID` and records nothing when it cannot.
