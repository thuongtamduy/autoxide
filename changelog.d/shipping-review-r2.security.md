- Module `mail`: a tenant's own sender (`mail.connection.smtp.from`) is used only with its own SMTP server
  (`mail.connection.smtp.url`); through the operator's SMTP server mail goes out with the operator's sender
  (`AUTOXIDE_MAIL_FROM`). A tenant administrator could otherwise send mail from any address, including the
  operator's own domain, through the operator's server.
