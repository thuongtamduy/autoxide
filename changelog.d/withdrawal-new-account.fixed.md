- Module `privacy`: the first use of a withdrawal link by a person whose account was just created is recorded also when the
  database read replica is behind; staff can record the answer of such a person at once. `ResourceResolver::resolve` reads the
  last commit (modules `auth` and `organizations` do).
