- Mail: `cc`, `bcc` and attachments (files of the `files` module, by id) on `Mail`. Each recipient is sent, counted
  against the sending limits, matched against the suppression list and logged on its own (`copy` in
  `GET /api/v1/mail/messages`); `bcc` addresses never appear in any header. Attachments are read with the rights of
  `Mail::on_behalf_of` when queued and again when sent: a file deleted or no longer viewable fails the mail with
  `failure: mail.attachment_unavailable`. New settings `AUTOXIDE_MAIL_MAX_RECIPIENTS`, `AUTOXIDE_MAIL_MAX_ATTACHMENTS`,
  `AUTOXIDE_MAIL_MAX_ATTACHMENT_BYTES`. In a sandbox, a mail with any recipient outside the allowed staff is held back
  whole.
