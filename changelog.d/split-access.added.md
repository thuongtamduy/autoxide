- `RelocationCheck::complete_split`, `keep_on_split` and `split_warnings` (unstable tier): on a split a module writes the
  rows the new tenant needs beyond those of its branch, keeps at the old tenant what must not leave with it, and tells the
  operator in the plan.
