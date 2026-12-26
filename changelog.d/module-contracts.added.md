- `OrgTree::frozen_among`: which of many organization units cannot be written now, in one call.
- `Manifest::cors_request_headers` and `cors_response_headers`: a module lists headers of its own that a web page may send
  or read.
- `StartContext::later_contributions` and `module::LaterContributions` are stable, with `all()` (every contribution) and
  `ready()` (for tests).
- Test kit: `TestDatabase::run_at` with `edge_instants()` runs a test at the instants rules about time get wrong;
  `TEST_CLOCK_START` starts the clock of every test at an instant.
