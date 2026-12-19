# syntax=docker/dockerfile:1
FROM rust:1-slim-trixie AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY assets ./assets
RUN cargo build --release --locked

FROM gcr.io/distroless/cc-debian13:nonroot
LABEL org.opencontainers.image.title="Ferrum" \
      org.opencontainers.image.description="Rust web server with a built-in AI inference gateway" \
      org.opencontainers.image.source="https://github.com/ghostland-dev/ferrum" \
      org.opencontainers.image.licenses="MIT"
COPY --from=build /app/target/release/ferrum /ferrum
COPY public /public
ENV BIND=0.0.0.0:8080 PUBLIC_DIR=/public LOG_FORMAT=json
EXPOSE 8080
USER nonroot
HEALTHCHECK --interval=15s --timeout=3s --retries=3 CMD ["/ferrum", "--healthcheck"]
ENTRYPOINT ["/ferrum"]
