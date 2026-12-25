- **Docker image**: this release has none to pull. Build it from the tag (`docker build -t autoxide:<version>
  https://github.com/thuongtamduy/autoxide.git#v<version>`), push it to your own registry if several machines use it, and
  set `AUTOXIDE_IMAGE` to its name.
- **Installed with `compose.quickstart.yml`**: the file now builds from a checkout of the tag; move your `.env` to
  `deploy/.env` there. When your old directory was not named `autoxide`, pass
  `-p <that directory's name>` to `docker compose`, or the server starts on new, empty volumes.
