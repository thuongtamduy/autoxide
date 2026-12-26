- Bulk export: an API key limited to one unit no longer sees the filter values of the exports of its owner.
- Bulk export: when the module fails an export that has filters, only its error code and its sentence with the values masked are
  kept (`export_handler_failed` when they were built at run time), so no failure, job or log repeats a filter value.
