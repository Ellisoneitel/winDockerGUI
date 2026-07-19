FROM node:22-bookworm AS web-build
WORKDIR /src
COPY package.json package-lock.json ./
RUN npm ci
COPY index.html tsconfig.json tsconfig.node.json vite.config.ts ./
COPY src ./src
RUN npm run build:web

FROM rust:1.88-bookworm AS server-build
WORKDIR /src
COPY src-tauri/Cargo.toml src-tauri/Cargo.lock ./src-tauri/
COPY src-tauri/build.rs ./src-tauri/build.rs
COPY src-tauri/src ./src-tauri/src
RUN cargo build --locked --manifest-path src-tauri/Cargo.toml --release --no-default-features --features server --bin windocker-server

FROM docker:29-cli AS docker-cli

FROM debian:bookworm-slim
RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends ca-certificates curl tar \
    && rm -rf /var/lib/apt/lists/*
COPY --from=docker-cli /usr/local/bin/docker /usr/local/bin/docker
COPY --from=docker-cli /usr/local/libexec/docker/cli-plugins/docker-compose /usr/local/libexec/docker/cli-plugins/docker-compose
COPY --from=server-build /src/src-tauri/target/release/windocker-server /usr/local/bin/windocker-server
COPY --from=web-build /src/dist /opt/windocker/web
ENV WINDOCKER_WEB_ROOT=/opt/windocker/web
EXPOSE 3000
ENTRYPOINT ["/usr/local/bin/windocker-server"]
