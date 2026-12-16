- Module `notifications`: web push to a user with several browsers no longer stops at the first browser that fails;
  the others still get the notification, a retry never sends it again to a browser that already got it, and a
  browser the push service reports gone (404 / 410) is unsubscribed.
