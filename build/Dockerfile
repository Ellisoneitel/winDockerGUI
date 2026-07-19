FROM node:22-bookworm AS node

FROM rust:1.88-bookworm AS toolchain
COPY --from=node /usr/local/ /usr/local/
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    build-essential \
    curl \
    file \
    libayatana-appindicator3-dev \
    libfuse2 \
    libgtk-3-dev \
    librsvg2-dev \
    libwebkit2gtk-4.1-dev \
    patchelf \
    pkg-config \
    wget \
    xdg-utils \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /app
ENV APPIMAGE_EXTRACT_AND_RUN=1

FROM toolchain AS dependencies
COPY package.json package-lock.json ./
RUN npm ci
COPY src-tauri/Cargo.toml src-tauri/Cargo.lock* ./src-tauri/
COPY src-tauri/build.rs ./src-tauri/build.rs
RUN mkdir -p src-tauri/src \
    && printf 'pub fn placeholder() {}\n' > src-tauri/src/lib.rs \
    && printf 'fn main() {}\n' > src-tauri/src/main.rs \
    && cargo fetch --locked --manifest-path src-tauri/Cargo.toml

FROM dependencies AS test
COPY . .
RUN npm test
RUN --mount=type=cache,id=windocker-test-target,target=/app/src-tauri/target \
    cargo test --locked --manifest-path src-tauri/Cargo.toml
RUN --mount=type=cache,id=windocker-test-target,target=/app/src-tauri/target \
    cargo test --locked --manifest-path src-tauri/Cargo.toml --no-default-features --features server --lib --bin windocker-server

FROM dependencies AS bundle
COPY . .
RUN npm run build

FROM scratch AS export
COPY --from=bundle /app/src-tauri/target/release/bundle/ /
