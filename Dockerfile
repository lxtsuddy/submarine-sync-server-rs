# Submarine sync server — the server and its commands in one image. The
# database runs in its own container (see docker-compose.yml).
#
# The program is compiled on the machine that builds the image, for the
# image's platform, so "docker buildx build --platform linux/amd64,linux/arm64 ."
# makes both without emulating the compiler.
FROM --platform=$BUILDPLATFORM rust:1.97-trixie AS build
ARG TARGETARCH
WORKDIR /src
RUN set -eux; \
    case "$TARGETARCH" in \
        amd64) target=x86_64-unknown-linux-gnu; gcc=x86-64-linux-gnu; libc=amd64 ;; \
        arm64) target=aarch64-unknown-linux-gnu; gcc=aarch64-linux-gnu; libc=arm64 ;; \
        *) echo "No build for $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    if [ "$(dpkg --print-architecture)" != "$TARGETARCH" ]; then \
        apt-get update; \
        apt-get install -y --no-install-recommends "gcc-$gcc" "libc6-dev-$libc-cross"; \
        rm -rf /var/lib/apt/lists/*; \
    fi; \
    rustup target add "$target"; \
    echo "$target" > /target
ENV CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc \
    CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
# The dependencies first, in a layer of their own: a change to the server's
# code doesn't compile them again.
COPY Cargo.toml Cargo.lock ./
RUN set -eux; \
    mkdir src; echo 'fn main() {}' > src/main.rs; touch src/lib.rs; \
    cargo build --release --locked --target "$(cat /target)"; \
    rm -rf src
COPY schema.sql config.example.toml ./
COPY src ./src
RUN set -eux; \
    touch src/main.rs src/lib.rs; \
    cargo build --release --locked --target "$(cat /target)"; \
    cp "target/$(cat /target)/release/submarine-sync-server" /submarine-sync-server

# The program alone, to run it without Docker:
#   docker buildx build --target bin --output type=local,dest=. .
FROM scratch AS bin
COPY --from=build /submarine-sync-server /

FROM debian:trixie-slim
LABEL org.opencontainers.image.title="Submarine sync server" \
      org.opencontainers.image.source="https://github.com/lxtsuddy/submarine-sync-server-rs" \
      org.opencontainers.image.licenses="MIT"
# curl is for the health check below. Nothing else is needed: the mail's TLS
# carries its own root certificates.
RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends curl; \
    rm -rf /var/lib/apt/lists/*
COPY --from=build --chmod=0755 /submarine-sync-server /usr/local/bin/submarine-sync-server
COPY --chmod=0755 docker/entrypoint.sh /usr/local/bin/submarine-entrypoint

# Tells the admin panel's "browser on this machine" rule that connections from
# the host arrive from the container's gateway (src/util.rs, docker_gateway).
ENV SUBMARINE_IN_DOCKER=1

USER www-data
EXPOSE 8080
# Under SUBMARINE_BASE_PATH when one is set (without the trailing slashes the
# server drops too), or /health answers 404 and the app counts as unhealthy.
HEALTHCHECK --interval=30s --timeout=5s --start-period=90s --retries=3 \
    CMD curl -fsS -o /dev/null "http://127.0.0.1:8080$(printf '%s' "${SUBMARINE_BASE_PATH:-}" | sed 's#[[:space:]/]*$##; s#^[[:space:]]*##')/health" || exit 1
ENTRYPOINT ["submarine-entrypoint"]
CMD ["submarine-sync-server", "serve"]
