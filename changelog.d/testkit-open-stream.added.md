- Test kit: `TestRequest::open_stream` returns a `TestStream` that reads an answer whose body never ends
  (Server-Sent Events) piece by piece, without depending on axum or http-body-util.
