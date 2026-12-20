#!/usr/bin/env bash
# =============================================================================
# test-pkcs11.sh — PKCS#11 signer backend against a real SoftHSM2 token
# (0.37.0 B4d, docs/KEY_CUSTODY.md §7.3), in a Debian container.
#
# Nothing is installed on the host: the repo is mounted READ-ONLY, the cargo
# target and registry live in named Docker volumes (fast re-runs), the token
# lives in the container only. Each run:
#   1. initialises a fresh SoftHSM2 token (label pms-test, user PIN from a
#      0600 file as in production);
#   2. runs the ignored PKCS#11 tests of pms-wallet (token signer: import of an
#      existing key, generation in the token, signature verified by k256 and
#      by the wallet verifier, low-S) and of pms-server (boot policy with a
#      token signer + node secrets; block signed through the token accepted by
#      the consensus verifier);
#   3. drives the real tools-cli: pkcs11-keygen / pkcs11-import, and a
#      cold-authority approval signed in the token (authority-approve
#      --pkcs11, 0.37.0 B4e).
#
# Usage : bash scripts/test-pkcs11.sh            (needs a running Docker)
#   PKCS11_TEST_FILTER=<name>  run only matching tests
# =============================================================================
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
IMAGE=pms-pkcs11-test:latest

docker info >/dev/null 2>&1 || { echo "Docker is not running" >&2; exit 1; }
echo "== build $IMAGE =="
docker build -q -t "$IMAGE" "$ROOT/docker/pkcs11-test" >/dev/null

docker run --rm \
    -v "$ROOT:/work:ro" \
    -v pms-pkcs11-target:/target \
    -v pms-pkcs11-cargo:/usr/local/cargo/registry \
    -e CARGO_TARGET_DIR=/target \
    -e PKCS11_TEST_FILTER="${PKCS11_TEST_FILTER:-}" \
    "$IMAGE" bash -euo pipefail -c '
        mkdir -p /softhsm/tokens
        printf "directories.tokendir = /softhsm/tokens\nobjectstore.backend = file\nlog.level = ERROR\n" > /softhsm/softhsm2.conf
        softhsm2-util --init-token --free --label pms-test --pin 123456 --so-pin 12345678 >/dev/null
        umask 077; printf "123456\n" > /softhsm/pin
        export PMS_PKCS11_TOKEN_LABEL=pms-test PMS_PKCS11_PIN_FILE=/softhsm/pin
        echo "== token pms-test ready ($(softhsm2-util --version)) =="
        cargo test --locked -p pms-wallet --features pkcs11 --test pkcs11_softhsm \
            -- --ignored --nocapture --test-threads=1 $PKCS11_TEST_FILTER
        cargo test --locked -p pms-server --features pkcs11 --test node_identity_pkcs11 \
            -- --ignored --nocapture --test-threads=1 $PKCS11_TEST_FILTER
        echo "== tools-cli pkcs11-keygen / pkcs11-import (real CLI) =="
        cargo build --locked -q -p tools-cli --features pkcs11
        CLI=/target/debug/tools-cli
        umask 077; printf "cli node secrets passphrase\n" > /softhsm/pass
        export PMS_COORDINATOR_KEY_PASSPHRASE_FILE=/softhsm/pass
        # The CLI reads the token from the engine config, like the engine.
        p11cfg() { printf "[secrets.pkcs11]\nmodule_path = \"%s\"\ntoken_label = \"pms-test\"\nkey_label = \"%s\"\n" "$PMS_PKCS11_MODULE" "$1" > "/softhsm/$1.toml"; }
        p11cfg cli-generated; p11cfg cli-imported
        $CLI pkcs11-keygen /softhsm/cli-generated.toml /softhsm/node-secrets.enc
        test -s /softhsm/node-secrets.enc
        $CLI gen-coordinator /softhsm/node.key.enc /softhsm/coord.json --sealed >/dev/null
        $CLI export-node-secrets /softhsm/node.key.enc /softhsm/imported-secrets.enc >/dev/null
        $CLI pkcs11-import /softhsm/cli-imported.toml /softhsm/node.key.enc
        if $CLI pkcs11-import /softhsm/cli-imported.toml /softhsm/node.key.enc 2>/tmp/dup; then
            echo "FAIL: a second import under the same label was accepted"; exit 1
        fi
        grep -q "already holds objects labelled" /tmp/dup \
            || { echo "FAIL: second import refused for the wrong reason:"; cat /tmp/dup; exit 1; }
        echo "  second import under the same label refused"
        echo "== tools-cli authority-approve --pkcs11 (approver key in the token) =="
        p11cfg approver
        APPROVER_PK=$($CLI pkcs11-keygen /softhsm/approver.toml /softhsm/approver-secrets.enc \
            | sed -n "s/.*coordinator_public_key *= *\"\(04[0-9a-f]*\)\".*/\1/p")
        test -n "$APPROVER_PK"
        # An approver file uses [pkcs11] (no engine config on an approver laptop).
        printf "[pkcs11]\nmodule_path = \"%s\"\ntoken_label = \"pms-test\"\nkey_label = \"approver\"\n" "$PMS_PKCS11_MODULE" > /softhsm/approver-laptop.toml
        $CLI rotate-coordinator-key --old-pk "04$(printf "a%.0s" $(seq 128))" --new-key /softhsm/node.key.enc \
            --recovery --network-id pms-test-v1 --request-out /softhsm/rotation.json 2>/dev/null
        $CLI authority-approve /softhsm/rotation.json --pkcs11 /softhsm/approver-laptop.toml --yes
        grep -q "\"pubkey_hex\": \"$APPROVER_PK\"" /softhsm/rotation.json \
            || { echo "FAIL: the token approval is not in the request"; cat /softhsm/rotation.json; exit 1; }
        echo "  approval signed in the token and verified by the CLI (${APPROVER_PK:0:16}…)"
        echo "PKCS11 TESTS PASSED"
    '
