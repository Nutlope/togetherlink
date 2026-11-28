# syntax=docker/dockerfile:1.7
FROM rust:1.88-slim AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock build.rs ./
COPY src/ ./src/
COPY migration-public/ ./migration-public/
COPY vendor/together-skills/ ./vendor/together-skills/
RUN cargo build --release --locked \
    && target/release/mad-together --version

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*
COPY --chmod=0755 --from=builder /src/target/release/mad-together /usr/local/bin/mad-together
RUN for name in togetherlink tlink tclaude tcodex topencode tpi; do \
      ln -sfn mad-together "/usr/local/bin/${name}"; \
    done \
    && /usr/local/bin/mad-together --version \
    && /usr/local/bin/mad-together skills validate
ENTRYPOINT ["/usr/local/bin/mad-together"]
CMD ["--help"]
