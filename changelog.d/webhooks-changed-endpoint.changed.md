- Module `webhooks`: after an endpoint changes (owner, events, URL, turned on), a delivery recorded before the change
  is checked again against the endpoint's current events and owner before it is sent; one that no longer qualifies
  ends `failed` without a request.
