- `http::Download::sandboxed()` sends the API's `Content-Security-Policy` (with `sandbox`) with a file even when the
  server's security headers are turned off, for HTML that holds text a tenant wrote.
