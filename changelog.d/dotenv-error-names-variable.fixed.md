- A `.env` line whose value cannot be read (spaces outside double quotes, an unclosed quote) now names the variable
  in the error, for example ``the line of `ADMIN_PASSWORD` cannot be read``. Before, only a character position was
  shown. The value itself is never printed.
