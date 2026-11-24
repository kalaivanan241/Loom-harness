# Stage 1: Build frontend
FROM node:22-alpine AS frontend
WORKDIR /build/frontend
COPY frontend/package.json frontend/package-lock.json* ./
RUN npm ci
COPY frontend/ ./
RUN npm run build

# Stage 2: Build Rust binary (it embeds the plugin SDK, templates and
# prompts from packages/ at compile time)
FROM rust:1-bookworm AS backend
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
COPY packages/ packages/
RUN cargo build --release --bin loom_cli

# Stage 3: The plugin builder and its dependencies. Plugin Studio builds
# plugins on the server with Node, esbuild and TypeScript from packages/.
# Same Debian as the runtime, so esbuild's native binary fits.
FROM node:22-bookworm-slim AS plugin-builder
WORKDIR /build
COPY packages/ packages/
RUN cd packages/plugin-builder && npm ci --omit=dev --no-audit --no-fund

# Stage 4: Final runtime image
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y ca-certificates git && rm -rf /var/lib/apt/lists/*

COPY --from=backend /build/target/release/loom_cli /usr/local/bin/loom
COPY --from=frontend /build/frontend/dist /opt/loom/frontend/dist
# The core DocTypes (User, Role, Changeset…) the server syncs at start.
COPY core_doctypes/ /opt/loom/core_doctypes/
# Node and packages/ for Plugin Studio's builds (LOOM_PACKAGES_DIR).
COPY --from=plugin-builder /usr/local/bin/node /usr/local/bin/node
COPY --from=plugin-builder /build/packages /opt/loom/packages
ENV LOOM_PACKAGES_DIR=/opt/loom/packages

WORKDIR /opt/loom

ENV DATABASE_URL=postgres://loom:loom@postgres/mysite_localhost

EXPOSE 8000

CMD ["loom", "serve", "--frontend-dir", "/opt/loom/frontend/dist"]
