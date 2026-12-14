- Module `webhooks`: a delivery whose host name resolves only to private or loopback addresses now fails at once with
  that reason in `last_error` instead of being retried for about a day and a half. Such failures, and those of a URL
  that is itself a private address, now count as final failures for the endpoint pause rule. The address is still
  checked at every connection; resend with `redeliver` or `recover` once it is fixed.
- Module `auth`: the OpenAPI description of `GET /api/v1/auth/oauth/authorize` now matches the server: every invalid
  request answers 400 (codes `auth.oauth_client_invalid`, `auth.oauth_redirect_invalid`, `auth.oauth_request_invalid`)
  and is never redirected back to the client.
