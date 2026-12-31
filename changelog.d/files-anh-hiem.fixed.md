- Module `files`: text that people or programs wrote into the structure of a HEIC / AVIF image or image sequence (item and handler
  names, data references, unknown boxes among the references and edit lists) no longer leaves with the copy sent to people who are not
  signed in. A damaged image whose metadata points into the structure of the file itself is refused (`files.location_not_removable`)
  instead of being sent as a file no program opens.
- Module `files`: an SVG image with a `srcset` whose density is fractional (`1.5x`) keeps its pictures readable once their metadata is
  removed.
