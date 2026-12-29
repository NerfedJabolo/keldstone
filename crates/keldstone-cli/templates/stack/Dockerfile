FROM rust:1.89-bookworm AS builder
WORKDIR /app
COPY . .
RUN cargo build --release

FROM debian:bookworm-slim
COPY --from=builder /app/target/release/__PACKAGE__ /usr/local/bin/app
ENV RUST_LOG=info
EXPOSE 3000
ENTRYPOINT ["app"]
