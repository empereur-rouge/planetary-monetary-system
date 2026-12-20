# Test image for the PKCS#11 signer backend (0.37.0 B4d).
#
# Debian trixie like the engine runtime image, SoftHSM2 as the software token
# (Debian `softhsm2` 2.6.1: secp256k1 key pairs + CKM_ECDSA on a digest;
# CKM_ECDSA_SHA256 is NOT offered, the backend hashes locally), plus the build
# dependencies of the workspace (RocksDB → clang). Used by
# scripts/test-pkcs11.sh; never shipped.
FROM rust:1.91-slim-trixie

RUN apt-get update -o Acquire::Retries=5 \
 && apt-get install -y --no-install-recommends -o Acquire::Retries=5 \
        softhsm2 opensc openssl \
        clang llvm libclang-dev protobuf-compiler pkg-config libssl-dev \
 && rm -rf /var/lib/apt/lists/*

ENV PMS_PKCS11_MODULE=/usr/lib/softhsm/libsofthsm2.so \
    SOFTHSM2_CONF=/softhsm/softhsm2.conf
WORKDIR /work
