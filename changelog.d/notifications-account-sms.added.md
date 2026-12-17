- Module `notifications`: a notification to a user now reaches them by SMS on the `sms` channel, at the verified phone
  number module `auth` keeps for the account (an unverified number, none, a disabled account or `auth` turned off:
  `no_address`). The number is checked again right before sending, so a number removed or changed while the message
  waited is not used.
