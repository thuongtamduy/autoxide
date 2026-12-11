- Module `auth`: OIDC sign-in and linking bind the browser by default: `POST …/start` returns a `browser_secret` that
  the callback must send back. Send `"bind_browser": false` to opt out.
