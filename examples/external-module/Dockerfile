# syntax=docker/dockerfile:1
#
# Image of the `acme` server: the official Autoxide modules plus the module of this workspace. Build it from
# the folder of this file (it needs a committed `Cargo.lock`):
#
#   docker build -t acme .
#   docker run --rm -p 8080:8080 -v acme-data:/var/lib/acme/data acme
#
# Deploying it (settings, first run, migrations, PostgreSQL): "Deploying a server with your module" in
# https://github.com/thuongtamduy/autoxide/blob/main/docs/MODULE_GUIDE.md. It follows the Dockerfile of the
# Autoxide repository, minus its build cache layer and licence report, and runs as a user that is not root on an
# image without a shell.

# Same version as `rust-toolchain.toml` (it is also the tag of the image below).
ARG RUST_VERSION=1.100.1

# --- build ---------------------------------------------------------------------
# Base images are pinned by digest (the tag is for readers): a tag that is pushed again cannot change the build.
FROM rust:1.100.1-slim-trixie@sha256:391b75c3f92c9be38199a8c5b93a4e05394f1b33e288aac99f327706f918a578 AS build
ARG RUST_VERSION
# `--remap-path-prefix` removes the build paths from the binary, so it does not depend on the machine that built it.
ENV RUSTUP_TOOLCHAIN=${RUST_VERSION} \
    CARGO_INCREMENTAL=0 \
    RUSTFLAGS="--remap-path-prefix=/src=/build --remap-path-prefix=/usr/local/cargo/registry/src=/cargo-registry"
WORKDIR /src
# `.cargo/config.toml` is read by `cargo` from here: it builds the bundled SQLite with the query planner
# stability guarantee (without it `acme doctor` warns of about twice the CPU per request) and AWS-LC, the TLS crypto
# library, from its bundled source.
COPY . .
# `--locked`: build exactly the versions of `Cargo.lock`. Cargo also fetches the Autoxide core from git here.
RUN cargo build --release --locked -p acme-server \
    && mkdir -p /rootfs/var/lib/acme/data /rootfs/var/lib/acme/backups

# --- run -----------------------------------------------------------------------
# Distroless: only glibc, the certificate roots and time zones, no shell and no package manager, so there is little
# to attack or patch. The binary is built on Debian 13 against glibc, hence the `cc` variant of Debian 13.
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
COPY --from=build /src/target/release/acme /usr/local/bin/acme
# Everything the server writes to disk (SQLite, uploaded files) lives in `data/`, owned by the user 10001 the
# server runs as. `backups/` is where `acme upgrade` copies the databases before migrating.
COPY --from=build --chown=10001:10001 /rootfs/var/lib/acme /var/lib/acme
USER 10001:10001
WORKDIR /var/lib/acme
VOLUME ["/var/lib/acme/data"]
# The defaults of the server listen on 127.0.0.1, which a container does not publish. SQLite goes to `data/`
# (the default `sqlite://data/…`); for PostgreSQL set `DATABASE_URL` when you run the image.
ENV AUTOXIDE_HTTP_ADDRESS=0.0.0.0:8080 \
    AUTOXIDE_LOG_FORMAT=json
EXPOSE 8080
# `acme healthcheck` asks the running server on this machine (the image has no shell or curl).
HEALTHCHECK --interval=30s --timeout=5s --start-period=60s --retries=3 CMD ["/usr/local/bin/acme", "healthcheck"]
ENTRYPOINT ["acme"]
CMD ["serve"]
