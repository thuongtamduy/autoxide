- `autoxide serve` names the fix when the port is busy (`AUTOXIDE_HTTP_ADDRESS`), a database that does not exist on
  PostgreSQL says so and shows the command to create it (the server's internal "at line 1021" is gone), and a
  `serve` that fails before the first migration no longer leaves an empty SQLite file and `data/` folder behind.
  `autoxide config` and `serve` also suggest `AUTOXIDE_HTTP_ADDRESS` for the guesses `AUTOXIDE_PORT`, `AUTOXIDE_HOST`
  and similar.
