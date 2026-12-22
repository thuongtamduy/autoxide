- `autoxide-testkit`: `TestAppBuilder::publish_users`, `TestApp::users` and `FakeUsers` (`set`, `remove`, `revoke`) are
  part of the stable Rust surface; no `unstable` feature needed.
- `FakeUsers::sign_in` and `FakeUsers::end_session` give a fake user a sign-in session and end it, to test that work
  queued in that session is refused by `PrincipalSnapshot::recheck` with `Rights::Acting`.
