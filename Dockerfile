# syntax=docker/dockerfile:1

FROM rust:1-alpine AS builder
WORKDIR /app

RUN apk add --no-cache musl-dev pkgconfig

COPY Cargo.toml Cargo.lock build.rs ./
COPY migrations ./migrations
COPY src ./src

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/app/target \
    cargo build --release --locked && \
    cp target/release/telebot-rust /tmp/telebot-rust

FROM alpine:3.21 AS runtime
RUN apk add --no-cache ca-certificates \
    && addgroup -g 65532 -S app \
    && adduser -u 65532 -S app -G app \
    && mkdir -p /app/data /app/workspace /app/config \
    && chown -R 65532:65532 /app

WORKDIR /app
COPY --from=builder /tmp/telebot-rust /usr/local/bin/telebot-rust
COPY config/default.toml /app/config/default.toml

USER 65532:65532
ENV CONFIG_PATH=/app/config/default.toml
ENV DATABASE_URL=sqlite:///app/data/telebot.db
ENV TOOL_WORKSPACE_ROOT=/app/workspace

ENTRYPOINT ["/usr/local/bin/telebot-rust"]
