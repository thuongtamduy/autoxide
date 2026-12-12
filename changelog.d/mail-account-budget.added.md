- Account mails (email verification, password reset, sign-in link, invitation, email-change notice) have their own
  sending budget per tenant (AUTOXIDE_MAIL_ACCOUNT_PER_MINUTE, default 30; AUTOXIDE_MAIL_ACCOUNT_PER_HOUR, default 300):
  a burst of other mail no longer delays them past the expiry of their link. Modules mark such a mail with
  `Mail::account()` (`MailPriority::Account`, unstable tier). Verification mails of self-registered accounts not yet
  confirmed keep using the ordinary budget.
