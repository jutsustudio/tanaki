# syntax=docker/dockerfile:1
# docker compose up -d --build
# Building on Alpine (musl) gives a static binary; the final image is scratch with only that binary.

FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM scratch
COPY --from=build /src/target/release/tanaki /tanaki
# The index lives in /data; the library is mounted read-only at /library.
ENV TANAKI_LIBRARY=/library TANAKI_DATA=/data TANAKI_BIND=0.0.0.0:25600
USER 65534:65534
EXPOSE 25600
ENTRYPOINT ["/tanaki"]
