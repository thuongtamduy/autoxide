- Module `notifications`: a web push subscription is accepted only on a push service named in
  `AUTOXIDE_NOTIFICATIONS_PUSH_HOSTS` (default: the push services of Chrome, Edge, Firefox, Opera, Samsung Internet and
  Safari), or a subdomain of one; any other endpoint is refused with 422 `notifications.push_subscription_invalid`. One
  rule checks the endpoint at registration and again at send time (`https`, no user info, a host name — no IP — on an
  allowed push service, default port), and the normalized URL is stored. The setting refuses IP addresses and
  single-label names. A subscription saved earlier on another host is skipped when sending (allowing its host again
  resumes delivery) and is removed first when the user reaches the device limit.
