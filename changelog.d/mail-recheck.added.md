- Mail: a module can have a queued mail checked again right before it is sent (`Mail::recheck`, `mail::MailRecheck`), so
  a refusal it has committed holds for mail still waiting for the sending limit or a retry. Such a mail is not sent; the
  mail log shows the new status `withdrawn`.
- Mail: `Mailer::rate` tells a module the sending limits in force for a tenant (`MailRate`). In the test kit,
  `FakeMailer::wanted` and `FakeMailer::set_rate`.
