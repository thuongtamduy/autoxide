- Rust: `Date` holds years 0001 to 9999 and `Timestamp` runs from 0001-01-01T00:00:00Z (`MIN`) to
  9999-12-30T22:00:00.999999Z (`MAX`): constructors and arithmetic return `None` or an error outside that range, the
  conversions from `jiff` types and the `+` / `-` operators clamp to it.
