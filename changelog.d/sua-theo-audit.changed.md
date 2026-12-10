- `AUTOXIDE_HTTP_CLIENT_IP_HEADER` is now a stable setting, like `AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT` and
  `AUTOXIDE_HTTP_TRUSTED_PROXIES` that depend on it; the three sit together in `.env.example`.
- The TLS crypto provider (`ring`) is selected without the API that rustls 0.23.48 deprecated; rustls is 0.23.48.
