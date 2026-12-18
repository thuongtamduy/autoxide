- Web push endpoints are checked by one rule at registration and at send time (https, no user info, a host name on
  an allowed push service, default port) and stored in normalized form. `AUTOXIDE_NOTIFICATIONS_PUSH_HOSTS` now refuses
  IP addresses and single-label names, and the default list adds `jmt17.google.com`. Subscriptions on a push service
  that is no longer allowed are removed first when a user reaches the device limit.
