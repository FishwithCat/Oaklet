FROM rust:slim-trixie AS toolchain
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential git pkg-config python3 libwebkit2gtk-4.1-dev libssl-dev \
    libxdo-dev libayatana-appindicator3-dev librsvg2-dev \
    && rm -rf /var/lib/apt/lists/*
RUN rustup component add rust-analyzer rust-src

FROM toolchain AS worker-build
WORKDIR /build
COPY packages/core/Cargo.toml packages/core/Cargo.lock packages/core/build.rs packages/core/tauri.conf.json ./
COPY packages/core/capabilities ./capabilities
COPY packages/core/icons ./icons
COPY packages/core/migrations ./migrations
COPY packages/core/src ./src
RUN TAURI_CONFIG='{"bundle":{"externalBin":null,"resources":null}}' \
    cargo test --locked --lib --no-run --message-format=json-render-diagnostics > /tmp/cargo-artifacts \
    && python3 -c 'import json, shutil, sys; artifacts = map(json.loads, sys.stdin); shutil.copyfile(next(a["executable"] for a in artifacts if a.get("executable") and a.get("profile", {}).get("test")), "/tool-worker")' < /tmp/cargo-artifacts \
    && chmod +x /tool-worker \
    && test -x /tool-worker

FROM toolchain AS fixture-deps
COPY scripts/bench/fixtures/hard-lab /fixture
RUN cargo fetch --locked --manifest-path /fixture/Cargo.toml
COPY scripts/bench/real_suite.py /real_suite.py
RUN python3 /real_suite.py /fixture-regex /tmp/archives \
    && cargo fetch --locked --manifest-path /fixture-regex/Cargo.toml

FROM toolchain
COPY --from=worker-build /tool-worker /usr/local/bin/oaklet-bench-worker
COPY --from=fixture-deps /usr/local/cargo/registry /opt/cargo-cache/registry
ENV HOME=/tmp CARGO_HOME=/tmp/cargo CARGO_TARGET_DIR=/tmp/target CARGO_NET_OFFLINE=true
ENTRYPOINT ["/bin/sh", "-c", "mkdir -p \"$CARGO_HOME\" && cp -R /opt/cargo-cache/registry \"$CARGO_HOME/registry\" && exec \"$@\"", "oaklet-bench"]
