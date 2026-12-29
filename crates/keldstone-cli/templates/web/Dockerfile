FROM rust:1 AS build
WORKDIR /app
COPY . .
RUN cargo build --release

FROM debian:bookworm-slim
WORKDIR /app
COPY --from=build /app/target/release/__PACKAGE__ /usr/local/bin/app
COPY --from=build /app/public /app/public
ENV KELDSTONE_ADDR=0.0.0.0:3000
EXPOSE 3000
CMD ["app"]
