- Module `webhooks`: deliveries are isolated per endpoint. At most `AUTOXIDE_WEBHOOKS_ENDPOINT_CONCURRENCY` (default 2)
  deliveries to one endpoint run at once; after 3 failed attempts in a row an endpoint backs off (5 s doubling up to
  5 min) and its other deliveries wait in the queue without using an attempt or a worker. A slow or hanging receiver no
  longer delays deliveries to other endpoints. A delivery still waiting when its retry window is over (about two hours
  plus 15 minutes) fails without being sent.
