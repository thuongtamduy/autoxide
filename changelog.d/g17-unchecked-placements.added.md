- `autoxide serve`: `AUTOXIDE_UNCHECKED_PLACEMENTS` names placements the server may start without checking when it
  cannot reach them (for data of modules that are not selected). Before, one unreachable placement stopped the whole
  server unless every unselected module was left out with `-name`; a listed placement that can be reached is still
  checked.
