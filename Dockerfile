# The Halo vault server image (linux/amd64 in CI):
#   docker build --platform linux/amd64 -t halo-server .
# See docs/server/README.md for running it.

# Base images are pinned by tag, not digest: CI builds with `--pull`, so each
# build picks up the tag's latest security updates.

# Skeleton: the workspace manifests with stub sources. It only changes when a
# manifest or Cargo.lock does, so the dependency layer below stays cached
# while the server's sources change.
FROM rust:1.94.0-slim-bookworm AS skeleton
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# Every .rs file stays (manifests may name examples, benches or bins) but is
# emptied: lib.rs files empty, the rest `fn main() {}`; other files go.
RUN echo 'fn main() {}' > /tmp/main.rs && : > /tmp/lib.rs \
    && find crates -type f ! -name Cargo.toml ! -name '*.rs' -delete \
    && find crates -type f -name '*.rs' ! -name lib.rs -exec cp /tmp/main.rs {} \; \
    && find crates -type f -name lib.rs -exec cp /tmp/lib.rs {} \; \
    && find crates -type d -empty -delete

# Builder: Rust pinned to the workspace MSRV (`rust-version` in Cargo.toml, the
# toolchain CI's msrv job uses). rust-toolchain.toml is left out of the build
# context (.dockerignore), so this compiler is the one used.
FROM rust:1.94.0-slim-bookworm AS builder
WORKDIR /src
# Dependencies first, against the stubs (no BuildKit-only features such as
# cache mounts, so the classic builder works too).
COPY --from=skeleton /src ./
RUN cargo build --release --locked -p halo-server --bin halo-server
# Then the real sources. COPY keeps the files' own times, which can be older
# than the stub builds, so touch every crate to force a rebuild of the ones
# the server links (cargo rebuilds only those). Naming them one by one let a
# newly linked crate keep its empty stub.
COPY crates ./crates
RUN find crates -type f -exec touch {} + \
    && cargo build --release --locked -p halo-server --bin halo-server \
    && cp target/release/halo-server /usr/local/bin/halo-server

FROM debian:bookworm-slim
# ca-certificates: the system roots LDAPS/StartTLS trust for a publicly signed
# directory. tzdata: the nightly backup runs at `backup_hour` in the container's local
# time, set with TZ (e.g. TZ=Europe/London).
RUN apt-get update \
    && apt-get install -y --no-install-recommends tzdata ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 halo \
    && useradd --system --uid 10001 --gid halo --home-dir /data --shell /usr/sbin/nologin halo \
    && mkdir /data \
    && chown halo:halo /data \
    && chmod 700 /data
COPY --from=builder /usr/local/bin/halo-server /usr/local/bin/halo-server
USER halo
ENV HALO_DATA=/data
VOLUME /data
EXPOSE 8080
# `healthcheck` asks the running server for GET /healthz itself; no curl needed.
HEALTHCHECK --interval=30s --timeout=10s --start-period=20s --retries=3 \
    CMD ["halo-server", "healthcheck"]
ENTRYPOINT ["halo-server"]
CMD ["serve"]
