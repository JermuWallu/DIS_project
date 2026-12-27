# One image for every Rust service and tool; the compose `command` picks the binary.
# The egui client is not built here (it runs on the player's PC).
FROM rust:1 AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release -p account-service -p game-server -p tools
RUN mkdir /out && cp target/release/account-service target/release/game-server \
    target/release/patch_static target/release/seed /out/ \
 && for b in demo_trades orphan_check crowd traffic; do if [ -f target/release/$b ]; then cp target/release/$b /out/; fi; done

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl
COPY --from=build /out/ /usr/local/bin/
COPY topology.toml /app/topology.toml
ENV WOAH_TOPOLOGY=/app/topology.toml WOAH_DB_NETWORK=docker
WORKDIR /app
