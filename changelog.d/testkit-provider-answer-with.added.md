- Test kit: `FakeProviderServer::answer_with(|request| …)` computes an answer from the request (a token endpoint checking
  a PKCE verifier, a JWKS that rotates). It is asked first; `None` falls back to the queued answers.
