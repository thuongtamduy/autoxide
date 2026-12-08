- Module `plans`: two overlapping runs of the payment reminder schedule no longer send the same reminder twice: a run
  claims the reminder on the billing period before sending the mail, and gives it back if sending fails.
