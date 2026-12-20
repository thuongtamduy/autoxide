- Module `auth`: a database error (or an account deleted meanwhile) between counting a phone verification code against
  the rate limits and sending the SMS no longer uses up the account, number, tenant, and server-wide limits: no SMS
  left, so every counted send is given back.
