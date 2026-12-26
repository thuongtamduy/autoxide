- Bulk import: `Importer::grouped_by(column)` keeps the rows of one document together. They are written in one transaction
  or not at all, one bad row refuses its whole group, and `ImportHandler::check_group` checks a group as a whole, in a
  dry run too. `GET /api/v1/kernel/imports/importers` and `kernel.list_importers` return `grouped_by`.
