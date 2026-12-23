# =============================================================================
# Stage 1: Build Environment
# =============================================================================
FROM rust:1.100-bookworm AS builder

WORKDIR /app

# Install build dependencies
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config \
    python3 \
    && rm -rf /var/lib/apt/lists/*

# Cache dependencies by copying only Cargo files first
COPY Cargo.toml Cargo.lock ./
COPY crates/search-index/Cargo.toml ./crates/search-index/Cargo.toml

# Create dummy src to build dependencies
RUN mkdir -p src crates/search-index/src && \
    echo 'fn main() { println!("dummy"); }' > src/main.rs && \
    echo '' > crates/search-index/src/lib.rs && \
    cargo build --profile production --locked && \
    rm -rf src crates/search-index/src

# Copy actual source code
COPY src ./src
COPY crates ./crates

# Touch main.rs to invalidate cache for actual build
RUN touch src/main.rs crates/search-index/src/lib.rs

# Build the application
RUN cargo build --profile production --locked

# Strip the binary for smaller size
RUN strip target/production/parabible-server

# Carry the notices for the compiled application, fonts and
# resolved dependency versions into the runtime image.
COPY LICENSE NOTICE.md ./notices/
COPY scripts/license_notices.py ./scripts/
COPY assets/fonts ./assets/fonts
RUN cp assets/fonts/SBL_BLit.LICENSE.txt src/preview/assets/UFL.txt notices/ && \
    python3 scripts/license_notices.py > notices/THIRD-PARTY.txt

# =============================================================================
# Stage 2: Runtime Environment (Distroless)
# =============================================================================
FROM gcr.io/distroless/cc-debian12 AS runtime

WORKDIR /app

# Copy the compiled binary
COPY --from=builder /app/target/production/parabible-server /app/parabible-server

# The preview cards' Hebrew and Greek font, a separate work under its own
# licence, which travels with it. The server reads it at startup.
COPY --from=builder /app/assets/fonts /app/assets/fonts

COPY --from=builder /app/notices /usr/share/doc/parabible-server

USER nonroot

# Expose the API port
EXPOSE 3000

# Environment variables with defaults
ENV HOST=0.0.0.0 \
    PORT=3000 \
    RUST_LOG=info \
    ARTIFACT_DIR=/artifacts

# Run the server
CMD ["/app/parabible-server"]
