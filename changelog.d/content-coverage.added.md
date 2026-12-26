- Content scanning (experimental): a verdict says how much was looked at (`Verdict::coverage`: `Partial` until the scanner
  calls `Verdict::complete`), and `Verdict::is_clean` is true only when everything was looked at and nothing was found.
