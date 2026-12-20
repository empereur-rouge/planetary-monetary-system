# ------------------------------------------------------------------------------
# 1. FRONTEND BUILDER
# ------------------------------------------------------------------------------
FROM node:20-alpine AS frontend-builder
WORKDIR /app
COPY pms-dashboard/package*.json ./
RUN npm install
COPY pms-dashboard/ .
RUN npm run build

# ------------------------------------------------------------------------------
# 2. RUST BUILDER: Dependency caching via dummy crates
# ------------------------------------------------------------------------------
FROM rustlang/rust:nightly AS builder

# Install build dependencies for RocksDB and Protobuf.
# The Debian CDN (Fastly) intermittently resets connections on the large LLVM
# .debs ("Error reading from server. Remote end closed connection" / repeated
# "Tried to start delayed item ... but failed", seen 2026-07). apt's in-session
# Acquire::Retries alone doesn't recover, so we RE-RUN apt-get install in a loop:
# apt caches successfully-fetched packages and resumes partial large files via
# Range requests, so each attempt makes cumulative progress until complete.
# Pipeline-Depth=0 disables HTTP pipelining (the direct cause of the delayed-item
# resets on flaky links).
RUN apt-get update -o Acquire::Retries=5 && \
    for i in $(seq 1 8); do \
        echo "=== apt-get install attempt $i/8 ==="; \
        apt-get install -y \
            -o Acquire::Retries=5 \
            -o Acquire::http::Pipeline-Depth=0 \
            clang \
            llvm \
            libclang-dev \
            protobuf-compiler \
            pkg-config \
            libssl-dev \
        && break; \
        echo "=== attempt $i failed; sleeping 15s before retry ==="; \
        sleep 15; \
    done && \
    dpkg -s clang protobuf-compiler libssl-dev pkg-config >/dev/null && \
    rm -rf /var/lib/apt/lists/*

WORKDIR /app

# --- Step A: Copy only manifests + lockfile (rarely changes) ---
COPY Cargo.toml Cargo.lock ./
COPY bin/Cargo.toml bin/Cargo.toml
COPY crates/pms-wallet/Cargo.toml crates/pms-wallet/Cargo.toml
COPY crates/pms-core/Cargo.toml crates/pms-core/Cargo.toml
COPY crates/pms-server/Cargo.toml crates/pms-server/Cargo.toml
COPY crates/pms-storage/Cargo.toml crates/pms-storage/Cargo.toml
COPY crates/pms-utils/Cargo.toml crates/pms-utils/Cargo.toml
COPY crates/pms-token/Cargo.toml crates/pms-token/Cargo.toml
COPY crates/pms-types-transaction/Cargo.toml crates/pms-types-transaction/Cargo.toml
COPY crates/pms-types-mint/Cargo.toml crates/pms-types-mint/Cargo.toml
COPY crates/pms-types-payload/Cargo.toml crates/pms-types-payload/Cargo.toml
COPY crates/pms-types/Cargo.toml crates/pms-types/Cargo.toml
COPY crates/pms-types-block/Cargo.toml crates/pms-types-block/Cargo.toml
COPY crates/pms-network/Cargo.toml crates/pms-network/Cargo.toml
COPY crates/pms-interface/Cargo.toml crates/pms-interface/Cargo.toml
COPY crates/pms-wire/Cargo.toml crates/pms-wire/Cargo.toml
COPY crates/tools-cli/Cargo.toml crates/tools-cli/Cargo.toml
COPY crates/pms-config/Cargo.toml crates/pms-config/Cargo.toml
COPY crates/pms-testkit/Cargo.toml crates/pms-testkit/Cargo.toml
COPY crates/pms-types-dag/Cargo.toml crates/pms-types-dag/Cargo.toml
COPY crates/pms-errors/Cargo.toml crates/pms-errors/Cargo.toml
COPY crates/pms-ledger/Cargo.toml crates/pms-ledger/Cargo.toml
COPY crates/pms-event/Cargo.toml crates/pms-event/Cargo.toml
COPY crates/pms-types-nft/Cargo.toml crates/pms-types-nft/Cargo.toml
COPY crates/pms-gateway/Cargo.toml crates/pms-gateway/Cargo.toml
COPY crates/pms-bridge/Cargo.toml crates/pms-bridge/Cargo.toml
COPY crates/pms-types-contract/Cargo.toml crates/pms-types-contract/Cargo.toml
COPY crates/pms-types-economics/Cargo.toml crates/pms-types-economics/Cargo.toml
COPY crates/pms-economics/Cargo.toml crates/pms-economics/Cargo.toml
COPY crates/pms-contracts/Cargo.toml crates/pms-contracts/Cargo.toml

# --- Step B: Create dummy source files so cargo resolves the dependency graph ---
RUN mkdir -p bin/src && echo 'fn main() {}' > bin/src/main.rs \
    && for crate in \
        pms-wallet pms-core pms-server pms-storage pms-utils pms-token \
        pms-types-transaction pms-types-mint pms-types-payload pms-types \
        pms-types-block pms-network pms-interface pms-wire \
        tools-cli pms-config pms-testkit pms-types-dag pms-errors \
        pms-ledger pms-event pms-types-nft pms-bridge \
        pms-types-contract pms-types-economics pms-economics pms-contracts; do \
        mkdir -p "crates/$crate/src" && echo '' > "crates/$crate/src/lib.rs"; \
    done \
    && mkdir -p crates/pms-gateway/src && echo 'fn main() {}' > crates/pms-gateway/src/main.rs \
    && mkdir -p crates/tools-cli/src && echo 'fn main() {}' > crates/tools-cli/src/main.rs

# PKCS#11 signer (0.37.0 B4d) — off by default. An HSM-backed engine image:
#   docker build --build-arg CARGO_FEATURES="--features bin/pkcs11,tools-cli/pkcs11" .
# The vendor's PKCS#11 module (.so) is then mounted into the runtime container.
ARG CARGO_FEATURES=""

# --- Step C: Build dependencies only (cached as long as Cargo.toml/lock don't change) ---
RUN cargo build --release -p bin -p tools-cli $CARGO_FEATURES 2>/dev/null || true

# --- Step D: Copy real source code (only this layer invalidates on code changes) ---
COPY . .
# Touch all source files so cargo knows they changed vs the dummies
RUN find bin/src crates/*/src -name '*.rs' -exec touch {} +

# --- Step E: Build final binaries (only recompiles our crate code, deps are cached) ---
RUN cargo build --release -p bin -p tools-cli $CARGO_FEATURES

# ------------------------------------------------------------------------------
# 3. RUNTIME: Minimal production image
# ------------------------------------------------------------------------------
# Debian 13 (Trixie) - has GLIBC 2.38+ required by nightly Rust
FROM debian:trixie-slim AS runtime

# Install runtime dependencies (OpenSSL, CA certs)
RUN apt-get update && apt-get install -y \
    ca-certificates \
    libssl-dev \
    openssl \
    curl \
    && rm -rf /var/lib/apt/lists/*

# Create dedicated user
RUN useradd -ms /bin/bash pms
USER pms
WORKDIR /home/pms

# Copy binaries
COPY --from=builder /app/target/release/bin /usr/local/bin/pms-node
COPY --from=builder /app/target/release/tools-cli /usr/local/bin/
COPY --from=frontend-builder /app/dist ./pms-dashboard/dist

# Default directories for persistence
RUN mkdir -p /home/pms/data /home/pms/config /home/pms/tls

# Ports: P2P (8050), API (8080)
EXPOSE 8050 8080

# Healthcheck
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD /usr/local/bin/pms-node --version || exit 1

# Default Entrypoint
ENTRYPOINT ["pms-node"]
CMD ["--config", "/home/pms/config/config.toml"]
