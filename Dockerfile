FROM rust:1-bookworm AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
COPY templates ./templates
COPY web ./web
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/app/target \
    cargo build --release && cp target/release/pancake /usr/local/bin/pancake

FROM debian:bookworm-slim
COPY --from=build /usr/local/bin/pancake /usr/local/bin/pancake
EXPOSE 8787
CMD ["pancake"]
