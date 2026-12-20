FROM rust:bookworm AS builder

WORKDIR /src
COPY . .
RUN cargo build --locked --release -p swrc-server --bin swrc-warmshare

FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system warmshare \
    && useradd --system --gid warmshare --home-dir /data warmshare \
    && mkdir /data \
    && chown warmshare:warmshare /data

COPY --from=builder /src/target/release/swrc-warmshare /usr/local/bin/swrc-warmshare

USER warmshare
VOLUME ["/data"]
EXPOSE 8787
HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
    CMD curl --fail --silent http://127.0.0.1:8787/ >/dev/null || exit 1

ENTRYPOINT ["swrc-warmshare"]
CMD ["--listen", "0.0.0.0:8787", "--data", "/data", "--min-uploaders", "2"]
