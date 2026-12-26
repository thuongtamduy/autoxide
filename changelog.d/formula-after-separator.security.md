- Bulk export, import error files and the audit log's CSV: a part of a cell after a `;`, a tab or a line break that a spreadsheet
  would run as a formula also gets a leading `'`. Bulk import takes those marks off again. The audit log's CSV also covers
  full-width formula characters.
