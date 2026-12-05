- A request's `traceparent` header no longer becomes the parent of its span by default: the span starts its own trace
  and links to the caller's context, so outside clients cannot choose trace ids or force sampling. Set
  `AUTOXIDE_OTEL_TRUST_TRACEPARENT=true` when every request comes through your own gateway or services.
