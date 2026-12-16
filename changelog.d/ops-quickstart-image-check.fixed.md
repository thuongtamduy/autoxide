- `scripts/release-time-to-first-request.sh` reads the first administrator's password with `autoxide initial-password`
  (the image has no `cat`), as the README does; CI now runs the README quickstart against the image it builds, and the
  release metrics job no longer hides a failure of that script.
