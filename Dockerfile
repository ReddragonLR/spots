# Spots in a container: the board (Node) → one static binary (Rust, musl) → distroless.
# Data (database and token) lives in the /data volume. `just docker-test` checks this image.

FROM node:26-alpine AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npm run build

FROM rust:1.100-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src src
COPY migrations migrations
COPY skills skills
COPY --from=web /src/web/dist web/dist
RUN cargo build --release --locked && mkdir /data

FROM gcr.io/distroless/static-debian13:nonroot
COPY --from=build /src/target/release/spots /spots
COPY --from=build --chown=65532:65532 /data /data
# Listening beyond loopback is safe only behind TLS or a private network; see the README.
ENV SPOTS_HOME=/data SPOTS_BIND=0.0.0.0
VOLUME /data
EXPOSE 7777
ENTRYPOINT ["/spots"]
CMD ["serve"]
