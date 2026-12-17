- Bulk import writes in batches of 50 rows (was 500), checking again before each batch that the person who started it
  may still import: someone whose API key, permission or account is revoked mid-run gets at most 50 more rows written.
