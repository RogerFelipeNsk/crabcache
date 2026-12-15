# syntax=docker/dockerfile:1
FROM rust:1-slim-bookworm@sha256:e7e97f5b70b6b2ddad4aa07a235d2cf56863618ea254483aebf9e93fbac6f3bc AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked \
 && cp target/release/crabcache /crabcache \
 && strip /crabcache

# Distroless: no shell or package manager, runs as an unprivileged user.
FROM gcr.io/distroless/cc-debian12:nonroot@sha256:9dac0a79194e45a7da0158a9c6da57b217585af0786db3845d1f0ec1a0dd182f
LABEL org.opencontainers.image.title="CrabCache" \
      org.opencontainers.image.description="Redis-compatible cache with optional CrabPack dictionary compression" \
      org.opencontainers.image.source="https://github.com/RogerFelipeNsk/crabcache" \
      org.opencontainers.image.licenses="MIT"
COPY --from=build /crabcache /usr/local/bin/crabcache
# Listen on all interfaces inside the container. Protected mode is enabled by default and
# requires CRABCACHE_REQUIREPASS (or mTLS) to start unless CRABCACHE_PROTECTED_MODE=false is
# explicitly set.
ENV CRABCACHE_BIND=0.0.0.0
EXPOSE 6379
USER nonroot
ENTRYPOINT ["/usr/local/bin/crabcache"]
