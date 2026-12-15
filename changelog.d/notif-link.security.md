- Module `notifications`: a notification link is now checked strictly. A relative link must be a clean path
  (`/orders/1`: no `//` or `\` at the start, no `\` anywhere, no control characters, no encoded `/` or `\` first),
  so `/\evil.com` can no longer redirect a reader to another site. An absolute link must be `https` and point to
  the host of `AUTOXIDE_HTTP_PUBLIC_URL` or a host listed in the new `AUTOXIDE_NOTIFICATIONS_LINK_HOSTS`.
- Module `notifications`: a relative link is joined with the site address in email, digest, SMS and push, so
  the recipient gets a working link; the in-app inbox keeps the relative link.
