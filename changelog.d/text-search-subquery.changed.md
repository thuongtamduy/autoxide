- Kernel: `TextSearch::matches` in a subquery (`Sub::filter`, then `exists_in` or `in_sub`) goes through the text index on
  SQLite when the text is rare, so searching text kept in a child table (the translations of a product) no longer reads
  every text row of the tenant. Same rows, on both databases; no change to the calling code.
