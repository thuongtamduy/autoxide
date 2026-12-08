- Module `compliance`: the identity provider callback endpoint (`POST /api/v1/compliance/kyc/callbacks/{provider}`)
  now accepts a signed callback only when it names a verification attempt that the receiving tenant started with
  that provider; otherwise it answers 404 `compliance.kyc_callback_unknown` and stores nothing.
