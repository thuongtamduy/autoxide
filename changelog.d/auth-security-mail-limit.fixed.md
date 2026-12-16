- Module `auth`: security alert mails an attacker can trigger repeatedly (refresh token reused, ended session
  continued, OAuth refresh token reused) are limited to one per kind per person per hour counted from the last mail
  sent, instead of per clock hour: two events seconds apart around the top of the hour no longer send two mails.
