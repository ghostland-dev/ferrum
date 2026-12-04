FROM rust:1-slim AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY assets ./assets
RUN cargo build --release --locked

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /app/target/release/ferrum /ferrum
COPY public /public
ENV BIND=0.0.0.0:8080 PUBLIC_DIR=/public
EXPOSE 8080
USER nonroot
HEALTHCHECK --interval=15s --timeout=3s --retries=3 CMD ["/ferrum", "--healthcheck"]
ENTRYPOINT ["/ferrum"]
