- Kernel values: a computed decimal (`0.0000000000000000000000000001`, `1/3`, the largest value) written to a column now
  reads back. A timestamp sent with nanoseconds is truncated to microseconds when read, so SQLite and Postgres store,
  compare and page the same value; years before 0001 are refused (Postgres has no year 0). Adding a duration to a
  timestamp past year 9999 clamps instead of stopping the program.
