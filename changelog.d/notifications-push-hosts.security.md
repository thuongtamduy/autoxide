- Module `notifications`: a web push subscription is accepted only on a push service named in
  `AUTOXIDE_NOTIFICATIONS_PUSH_HOSTS` (default: the push services of Chrome, Edge, Firefox, Opera, Samsung Internet and
  Safari), or a subdomain of one; any other endpoint is refused with 422 `notifications.push_subscription_invalid`.
