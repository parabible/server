# =============================================================================
# Stage 1: Build Environment
# =============================================================================
FROM rust:1.84-bookworm AS builder

WORKDIR /app

# Install build dependencies
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config \
    libssl-dev \
    && rm -rf /var/lib/apt/lists/*

# Cache dependencies by copying only Cargo files first
COPY Cargo.toml Cargo.lock ./
COPY crates/search-index/Cargo.toml ./crates/search-index/Cargo.toml

# Create dummy src to build dependencies
RUN mkdir -p src crates/search-index/src && \
    echo 'fn main() { println!("dummy"); }' > src/main.rs && \
    echo '' > crates/search-index/src/lib.rs && \
    cargo build --release --locked && \
    rm -rf src crates/search-index/src

# Copy actual source code
COPY src ./src
COPY crates ./crates

# Touch main.rs to invalidate cache for actual build
RUN touch src/main.rs crates/search-index/src/lib.rs

# Build the application
RUN cargo build --release --locked

# Strip the binary for smaller size
RUN strip target/release/parabible-server

# =============================================================================
# Stage 2: Runtime Environment (Distroless)
# =============================================================================
FROM gcr.io/distroless/cc-debian12 AS runtime

WORKDIR /app

# Copy the compiled binary
COPY --from=builder /app/target/release/parabible-server /app/parabible-server

# Distroless runs as nonroot by default
USER nonroot

# Expose the API port
EXPOSE 3000

# Environment variables with defaults
ENV HOST=0.0.0.0 \
    PORT=3000 \
    RUST_LOG=info,tower_http=debug \
    CLICKHOUSE_URL=http://clickhouse:8123 \
    CLICKHOUSE_USER=default \
    CLICKHOUSE_PASSWORD="" \
    CLICKHOUSE_DB=parabible

# Run the server
CMD ["/app/parabible-server"]
