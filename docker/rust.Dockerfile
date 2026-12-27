# One image for every Rust service and tool; the compose `command` picks the binary.
# The egui client is not built here (it runs on the player's PC).
#
# The label marks everything that belongs to this project, also the unnamed images a new build
# leaves behind, so that scripts/deploy.sh can delete them and nothing else.
FROM rust:1 AS build
LABEL project=woah
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# One step on purpose: Docker's old builder keeps every step as an image. With the compile folder
# still in it, each build would leave 1 GB behind.
RUN cargo build --release --target-dir /tmp/target -p account-service -p game-server -p tools \
 && mkdir /out && cd /tmp/target/release \
 && cp account-service game-server patch_static seed demo_trades orphan_check crowd traffic backup /out/ \
 && rm -rf /tmp/target /usr/local/cargo/registry

FROM debian:trixie-slim
LABEL project=woah
# postgresql-client: pg_dump for the backups, in the same major version as the databases.
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates curl postgresql-client-17 \
 && rm -rf /var/lib/apt/lists/*
COPY --from=build /out/ /usr/local/bin/
COPY topology.toml /app/topology.toml
ENV WOAH_TOPOLOGY=/app/topology.toml WOAH_DB_NETWORK=docker
WORKDIR /app
