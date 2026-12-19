FROM rust:slim-bookworm AS builder
WORKDIR /app
COPY Cargo.toml ./
COPY migrations ./migrations
COPY src ./src
RUN cargo build --release

FROM debian:bookworm-slim
ARG APP_VERSION=dev
ENV APP_VERSION=$APP_VERSION
RUN apt-get update && apt-get install -y ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY --from=builder /app/target/release/skataxi /usr/local/bin/skataxi
COPY static /app/static
EXPOSE 8080
CMD ["skataxi"]
