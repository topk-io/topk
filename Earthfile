VERSION 0.8
IMPORT github.com/earthly/lib/rust:3.0.1 AS rust

# shared base: nextest as a prebuilt binary. `cargo install cargo-nextest`
# compiles it from source in every test target, ~2 min each, six times a run.
rust-base:
    FROM rust:slim
    ARG nextest_version=0.9.143
    RUN apt-get update && apt-get install -y curl && \
        arch=$(uname -m) && \
        curl -fsSL https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-${nextest_version}/cargo-nextest-${nextest_version}-${arch}-unknown-linux-gnu.tar.gz \
        | tar -xz -C /usr/local/cargo/bin cargo-nextest

fmt:
    FROM rust:slim
    RUN rustup component add rustfmt
    WORKDIR /sdk
    COPY --keep-ts . .
    RUN set -e; \
        cargo fmt --check --manifest-path topk-rs/Cargo.toml; \
        cargo fmt --check --manifest-path topk-sql/Cargo.toml; \
        cargo fmt --check --manifest-path topk-es/Cargo.toml; \
        cargo fmt --check --manifest-path topk-py/Cargo.toml; \
        cargo fmt --check --manifest-path topk-js/Cargo.toml; \
        cargo fmt --check --manifest-path topk-cli/Cargo.toml; \
        cargo fmt --check --manifest-path utils/test-macros/Cargo.toml

test:
    ARG --required region
    ARG --required host
    BUILD +test-rs --region=$region --host=$host
    BUILD +test-py --region=$region --host=$host
    BUILD +test-js --region=$region --host=$host
    BUILD +test-cli --region=$region --host=$host
    BUILD +test-sql --region=$region --host=$host
    BUILD +test-es --region=$region --host=$host

test-rs:
    FROM +rust-base

    # The transport tests connect to api.localhost.
    RUN apt-get update && apt-get install -y protobuf-compiler libnss-myhostname
    COPY +test-sandbox/topk-test-sandbox /usr/local/bin/topk-test-sandbox

    DO rust+INIT --keep_fingerprints=true

    # copy source code
    WORKDIR /sdk
    ARG EARTHLY_GIT_HASH
    COPY --keep-ts . .

    WORKDIR /sdk/topk-rs

    DO rust+CARGO --args="nextest archive -p topk-rs --all-features --archive-file e2e.tar.zst" # compile tests

    ARG --required region
    ARG --required host
    DO +SETUP_ENV --region=$region --host=$host

    # test
    ARG args=""
    ENV FORCE_COLOR=1
    RUN --no-cache --secret TOPK_API_KEY \
        TOPK_API_KEY=$TOPK_API_KEY topk-test-sandbox cargo nextest run --archive-file e2e.tar.zst --no-fail-fast -j 16 $args


test-py:
    FROM rust:slim

    # install dependencies
    RUN apt-get update && apt-get install -y protobuf-compiler python3-venv
    RUN cargo install maturin@1.9.0 --locked
    COPY +test-sandbox/topk-test-sandbox /usr/local/bin/topk-test-sandbox

    # setup python
    RUN python3 -m venv /venv \
        && . /venv/bin/activate \
        && pip install --upgrade pip \
        && pip install pytest pytest-xdist pytest-asyncio patchelf

    # install pyright
    RUN . /venv/bin/activate && pip install pyright[nodejs]

    # install numpy and pillow
    RUN . /venv/bin/activate && pip install numpy pillow

    # source code
    WORKDIR /sdk
    ARG EARTHLY_GIT_HASH
    COPY . .

    WORKDIR /sdk/topk-py

    # type check
    RUN . /venv/bin/activate && pyright

    # build
    RUN --mount=type=cache,target=/usr/local/cargo/registry \
        --mount=type=cache,target=/usr/local/cargo/git \
        . /venv/bin/activate && maturin develop

    ARG --required region
    ARG --required host
    DO +SETUP_ENV --region=$region --host=$host

    # test
    ARG args=""
    RUN --no-cache --secret TOPK_API_KEY \
        . /venv/bin/activate \
        && TOPK_API_KEY=$TOPK_API_KEY topk-test-sandbox pytest -n auto --tb=long --durations=50 --color=yes -vv $args

test-js:
    FROM node:24-slim

    # install dependencies
    RUN apt-get update && apt-get install -y protobuf-compiler curl build-essential

    # install Rust
    RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
    ENV PATH="/root/.cargo/bin:${PATH}"

    COPY +test-sandbox/topk-test-sandbox /usr/local/bin/topk-test-sandbox

    # Ensure yarn bins are in the PATH
    ENV PATH="/sdk/topk-js/node_modules/.bin:${PATH}"

    # copy source code
    WORKDIR /sdk
    ARG EARTHLY_GIT_HASH
    COPY . .

    # save contents of typescript index.d.ts file in an env variable before build
    ENV D_TS_FILE_CONTENTS=$(cat /sdk/topk-js/index.d.ts)

    # build
    WORKDIR /sdk/topk-js
    ENV YARN_CACHE_FOLDER=/root/.yarn
    RUN --mount=type=cache,target=/root/.yarn yarn install

    RUN --mount=type=cache,target=/usr/local/cargo/registry \
        --mount=type=cache,target=/usr/local/cargo/git \
        yarn build && yarn typecheck

    # validate that the typescript definition index.d.ts file remains the same after the build
    RUN if [ "$D_TS_FILE_CONTENTS" != "$(cat /sdk/topk-js/index.d.ts)" ]; then \
        echo "❌ Typescript definition file changed after build" && \
        echo "Diff:"; \
        echo "$D_TS_FILE_CONTENTS" | diff - /sdk/topk-js/index.d.ts || true; \
        exit 1; \
    fi

    ARG --required region
    ARG --required host
    DO +SETUP_ENV --region=$region --host=$host
    # test
    ARG args=""
    RUN --no-cache --secret TOPK_API_KEY \
        TOPK_API_KEY=$TOPK_API_KEY topk-test-sandbox yarn test --colors $args

test-cli:
    FROM +rust-base

    # docker for WITH DOCKER; g++/cmake for bundled duckdb
    # libnss-myhostname resolves `*.localhost`, which the tests reach as `api.localhost`.
    RUN apt-get update && apt-get install -y protobuf-compiler jq curl docker.io pkg-config libssl-dev g++ cmake libnss-myhostname
    ARG compose_version=v5.5.0
    RUN mkdir -p /usr/local/lib/docker/cli-plugins && \
        curl -fsSL https://github.com/docker/compose/releases/download/${compose_version}/docker-compose-linux-$(uname -m) \
        -o /usr/local/lib/docker/cli-plugins/docker-compose && \
        chmod +x /usr/local/lib/docker/cli-plugins/docker-compose

    # sccache for rustc and the bundled duckdb C++ (cc-rs honors CC/CXX wrappers);
    # the ARGs come from CI, locally they are empty and sccache stays off.
    ARG sccache_version=0.17.0
    RUN arch=$(uname -m) && \
        curl -fsSL https://github.com/mozilla/sccache/releases/download/v${sccache_version}/sccache-v${sccache_version}-${arch}-unknown-linux-musl.tar.gz \
        | tar -xz -C /usr/local/bin --strip-components=1 --wildcards '*/sccache'
    # v2 cache service only: v1 is gone and sccache prefers it when both are set.
    ARG ACTIONS_RESULTS_URL=""
    ARG ACTIONS_RUNTIME_TOKEN=""
    IF [ -n "$ACTIONS_RESULTS_URL" ]
        ENV ACTIONS_RESULTS_URL=$ACTIONS_RESULTS_URL
        ENV ACTIONS_RUNTIME_TOKEN=$ACTIONS_RUNTIME_TOKEN
        ENV ACTIONS_CACHE_SERVICE_V2=on
        ENV SCCACHE_GHA_ENABLED=true
        ENV RUSTC_WRAPPER=sccache
        ENV CC="sccache cc"
        ENV CXX="sccache c++"
    END
    COPY +test-sandbox/topk-test-sandbox /usr/local/bin/topk-test-sandbox

    # copy source code
    WORKDIR /sdk
    ARG EARTHLY_GIT_HASH
    COPY --keep-ts . .

    WORKDIR /sdk/topk-cli

    # a real layer, not rust+CARGO's cache mount: WITH DOCKER below cannot read that.
    RUN --mount=type=cache,target=/root/.cargo/registry \
        --mount=type=cache,target=/root/.cargo/git \
        cargo nextest run -p topk-cli --all-features --all-targets --no-run && sccache --show-stats

    ARG --required region
    ARG --required host
    DO +SETUP_ENV --region=$region --host=$host

    # test
    ENV FORCE_COLOR=1
    ARG args=""
    # `--compose` does not wait on healthchecks; `up --wait` does.
    WITH DOCKER --compose docker-compose.import.yaml
        RUN --no-cache --secret TOPK_API_KEY --secret TOPK_TEST_USER --secret TOPK_TEST_PASSWORD \
            (docker compose -f docker-compose.import.yaml up -d --wait || \
             (docker compose -f docker-compose.import.yaml ps; \
              docker inspect --format '{{json .State.Health}}' default-mysql-1; \
              docker compose -f docker-compose.import.yaml logs --tail 50; exit 1)) && \
            TOPK_API_KEY=$TOPK_API_KEY TOPK_TEST_USER=$TOPK_TEST_USER TOPK_TEST_PASSWORD=$TOPK_TEST_PASSWORD \
            AWS_ENDPOINT_URL=http://localhost:9100 AWS_ACCESS_KEY_ID=rustfsadmin \
            AWS_SECRET_ACCESS_KEY=rustfsadmin AWS_REGION=us-east-1 \
            topk-test-sandbox cargo nextest run -p topk-cli --all-features --no-fail-fast $args
    END

test-sql:
    FROM +rust-base

    # install dependencies
    RUN apt-get update && apt-get install -y protobuf-compiler
    COPY +test-sandbox/topk-test-sandbox /usr/local/bin/topk-test-sandbox

    DO rust+INIT --keep_fingerprints=true

    # copy source code
    WORKDIR /sdk
    ARG EARTHLY_GIT_HASH
    COPY --keep-ts . .

    WORKDIR /sdk/topk-sql

    DO rust+CARGO --args="nextest archive -p topk-sql --all-features --archive-file sql.tar.zst" # compile tests

    ARG --required region
    ARG --required host
    DO +SETUP_ENV --region=$region --host=$host

    # test
    ARG args=""
    ENV FORCE_COLOR=1
    RUN --no-cache --secret TOPK_API_KEY \
        TOPK_API_KEY=$TOPK_API_KEY topk-test-sandbox cargo nextest run --archive-file sql.tar.zst --no-fail-fast -j 16 $args

#

test-es:
    FROM +rust-base

    # install dependencies
    RUN apt-get update && apt-get install -y protobuf-compiler
    COPY +test-sandbox/topk-test-sandbox /usr/local/bin/topk-test-sandbox

    DO rust+INIT --keep_fingerprints=true

    # copy source code
    WORKDIR /sdk
    ARG EARTHLY_GIT_HASH
    COPY --keep-ts . .

    WORKDIR /sdk/topk-es

    DO rust+CARGO --args="nextest archive -p topk-es --all-features --archive-file es.tar.zst" # compile tests

    ARG --required region
    ARG --required host
    DO +SETUP_ENV --region=$region --host=$host

    # test
    ARG args=""
    ENV FORCE_COLOR=1
    RUN --no-cache --secret TOPK_API_KEY \
        TOPK_API_KEY=$TOPK_API_KEY topk-test-sandbox cargo nextest run --archive-file es.tar.zst --no-fail-fast -j 16 $args

#

test-runner-builder:
    FROM +rust-base

    RUN apt-get update && apt-get install -y protobuf-compiler

    DO rust+INIT --keep_fingerprints=true

    WORKDIR /sdk
    ARG EARTHLY_GIT_HASH
    COPY --keep-ts . .

    WORKDIR /sdk/topk-rs
    ENV RUSTFLAGS="-C target-cpu=generic"
    ENV FORCE_COLOR=1
    DO rust+CARGO --args="nextest archive --release --all-features --archive-file test-runner.tar.zst"

    SAVE ARTIFACT test-runner.tar.zst
    SAVE ARTIFACT /usr/local/cargo/bin/cargo-nextest

test-runner:
    FROM rust:slim

    RUN apt-get update && apt-get install -y libnss-myhostname
    COPY +test-runner-builder/cargo-nextest /usr/local/bin/cargo-nextest
    COPY +test-sandbox/topk-test-sandbox /usr/local/bin/topk-test-sandbox
    COPY +test-runner-builder/test-runner.tar.zst /test-runner.tar.zst

    COPY --dir . /sdk

    WORKDIR /sdk/topk-rs
    ENTRYPOINT ["topk-test-sandbox", "cargo-nextest", "nextest", "run", "--archive-file", "/test-runner.tar.zst", "--no-fail-fast", "-j", "16"]

    ARG --required registry
    ARG --required tag
    SAVE IMAGE --push $registry:$tag

test-sandbox:
    FROM oven/bun:latest

    COPY --dir utils/ /workspace

    WORKDIR /workspace
    RUN bun install --frozen-lockfile
    RUN bun build --compile --outfile topk-test-sandbox test-sandbox.ts
    SAVE ARTIFACT topk-test-sandbox

#

SETUP_ENV:
    FUNCTION

    # region
    ARG --required host
    ARG --required region
    ENV TOPK_REGION=$region
    ENV TOPK_HOST=$host

    # setup dev environment
    IF [ "$region" = "emulator" ]
        IF [ -z "$host" ]
            LET host=$(getent hosts host.docker.internal | awk '{ print $1 }')
        END

        # forward traffic to dev cluster running on host
        HOST emulator.api.ddb $host
        HOST emulator.es.ddb $host
        HOST emulator.sql.ddb $host
        HOST api.ddb $host
        ENV TOPK_HOST=ddb
        ENV TOPK_HTTPS=false

        # `topk login` against the emulator issuer (`tk dev x oauth-server` on the host)
        ENV TOPK_AUTH_ISSUER=http://${host}:9091/
        ENV TOPK_AUTH_CLIENT_ID=emulator
        ENV TOPK_AUTH_AUDIENCE=http://localhost:5173

        # emulator gateway is plaintext: es on :80, pgwire on :5432
        ENV ES_URL=http://emulator.es.ddb
        ENV PGHOST=emulator.sql.ddb
        ENV PGSSLMODE=disable
    ELSE
        ENV ES_URL=https://${region}.es.${host}
        ENV PGHOST=${region}.sql.${host}

        # `topk login` for the CLI management tests: topk.dev trusts the stage tenant,
        # entered through the password grant of its "TopK CLI (e2e)" application
        # (TOPK_TEST_USER / TOPK_TEST_PASSWORD secrets).
        IF [ "$host" = "topk.dev" ]
            ENV TOPK_AUTH_ISSUER=https://topk-stage.us.auth0.com/
            ENV TOPK_AUTH_CLIENT_ID=QoqBIG4cI77vLO8LnIJUR93niodhT8j9
            ENV TOPK_AUTH_AUDIENCE=https://api.topk.dev
        END
    END
