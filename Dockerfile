# syntax=docker/dockerfile:1

# The build stages and the runtime image of the control plane.
#
# The web UI is built first and embedded into the Rust binary at compile time. The runtime image
# holds the binary and the files for the hosts. It runs as a non-root user. The base images are
# pinned by digest.

# Stage 1: build the web UI.
FROM node:22-bookworm-slim@sha256:c3de60bf2f9dd0ac6370e6117950ff62d6e339527e7472301c9c78a017978392 AS ui
WORKDIR /src/ui
COPY ui/package.json ui/package-lock.json ./
RUN npm ci
COPY ui/ ./
RUN npm run build

# Stage 2: build the control plane with the embedded UI.
FROM rust:1.100.1-bookworm@sha256:ee8a3230f0354f37138a93947f3e75893448215e160623e125340aa2da114b1d AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
COPY proto ./proto
# The Rust build embeds `ui/build` at compile time.
COPY --from=ui /src/ui/build ./ui/build
# CI passes the short revision as the build part of the version, and for a release the full
# version with its pre-release suffix.
ARG RESTICHUB_BUILD_VERSION
ARG RESTICHUB_RELEASE_VERSION
RUN cargo build --release --locked -p restichub-cp

# Stage 3: the agent packages, the install scripts and restic for the hosts (ADR-0057). A release
# replaces this empty stage: --build-context host-files=<the output of packaging/make-host-files.sh>.
FROM scratch AS host-files
WORKDIR /restic

# Stage 4: the runtime image.
#
# The runtime needs no CA certificate bundle: sqlx uses rustls with the bundled `webpki-roots`.
FROM debian:bookworm-slim@sha256:7c7b2c966bc9ee8cedfeef67e0e279108992c77681fa595db4a9d65c06ccc587 AS runtime
RUN useradd --system --uid 10001 --no-create-home restichub
COPY --from=build /src/target/release/restichub-cp /usr/local/bin/restichub-cp
COPY --from=host-files / /usr/share/restichub/download/
ENV RESTICHUB_DOWNLOAD_DIR=/usr/share/restichub/download
USER restichub
EXPOSE 8080
ENTRYPOINT ["restichub-cp"]
CMD ["serve"]
