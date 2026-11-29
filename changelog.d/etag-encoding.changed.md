- HTTP: a compressed response's strong `ETag` names its encoding (`"…-gzip"`, `"…-br"`, RFC 9110 §8.8.3);
  `If-Match` and `If-None-Match` read it as the same version, and a `304` returns the `ETag` the client sent.
  `If-Match` accepts a list (several values or header lines), compared with the newest version listed; before, a
  list always answered `412`.
