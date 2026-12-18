# syntax=docker/dockerfile:1

# 1. Chef base image with cargo-chef preinstalled
FROM lukemathwalker/cargo-chef:latest-rust-1-bookworm AS chef
WORKDIR /app

# 2. Compute the dependency recipe
FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

# 3. Cache & compile workspace dependencies, then build the application
FROM chef AS builder
COPY --from=planner /app/recipe.json recipe.json
RUN cargo chef cook --release --recipe-path recipe.json

COPY . .
RUN cargo build --release --bin hive-demo

# 4. Minimal production runtime image
FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 10001 hive

WORKDIR /app
COPY --from=builder /app/target/release/hive-demo /usr/local/bin/hive-demo
COPY --from=builder /app/examples/demo/templates /app/templates
COPY --from=builder /app/examples/demo/static /app/static

USER hive
# Also needs HIVE_SECRET_KEY and HIVE_ADMIN_PASSWORD when it runs (docker run -e NAME=value).
ENV HIVE_HOST=0.0.0.0
ENV HIVE_PORT=5000
ENV RUST_LOG=info

EXPOSE 5000
ENTRYPOINT ["/usr/local/bin/hive-demo"]
