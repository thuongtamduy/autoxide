- Module `mail`: an address is also checked as written, not only lowercased, so a character that lowercasing turns
  into a valid one (the Kelvin sign `K` becomes `k`) is refused instead of reaching the `To` header.
