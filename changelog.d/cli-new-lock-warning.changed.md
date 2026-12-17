- `cargo autoxide new`: when the release's `Cargo.lock` cannot be downloaded (for example `curl` is not installed),
  the warning now says what that means (libraries resolve to their newest versions, not the tested ones) and the
  exact URL to download by hand, where to save it and the command to run after.
