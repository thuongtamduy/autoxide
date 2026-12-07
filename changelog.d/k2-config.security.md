- Database URLs are now redacted in every form before they reach logs and `Debug` output, including a password that
  contains `/`, `?` or `#`, and a `password=` query parameter.
