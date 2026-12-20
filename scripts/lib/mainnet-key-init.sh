#!/usr/bin/env bash
# =============================================================================
# mainnet-key-init.sh — initialise la clé Coordinator mainnet SANS jamais
# l'écrire en clair (0.37.0 B4b, docs/KEY_CUSTODY.md §7.1).
#
# Exécuté sur le VPS par scripts/deploy-mainnet.sh (et localement par
# scripts/test-mainnet-key-init.sh contre le binaire natif). Étapes :
#
#   1. passphrase : fichier 0600 créé une seule fois, jamais écrasé (l'écraser
#      rendrait l'enveloppe existante inutilisable) ;
#   2. clé : `tools-cli gen-coordinator --sealed` → enveloppe chiffrée
#      `node.key.enc` + `coordinator.json` PUBLIC (adresse, clés publiques),
#      puis `export-node-secrets` → `node-secrets.enc` (clé X25519 + graines
#      des shards, scellées à part : B4c) ;
#   3. trésorerie : la liste d'adresses (générée sur le poste de l'opérateur,
#      clés privées restées là-bas) est signée avec l'enveloppe ;
#   4. ménage : toute copie claire laissée par un déploiement antérieur
#      (node.key, coordinator.key, treasury-keys/) est supprimée — le moteur
#      mainnet refuse de démarrer tant qu'une clé claire traîne à côté.
#
# Variables (toutes obligatoires sauf mention) :
#   TOOLS_CLI          commande qui lance tools-cli (mot à mot, ex.
#                      "docker compose -f X run --rm -T --entrypoint /usr/local/bin/tools-cli pms-engine")
#   HOST_PMS_DIR       dossier des clés vu de l'hôte       (ex. etc/pms)
#   CTR_PMS_DIR        le même vu par TOOLS_CLI            (ex. /home/pms/config/pms)
#   CTR_CONFIG         config.mainnet.toml vu par TOOLS_CLI
#   PASSPHRASE_FILE    fichier de passphrase vu de l'hôte  (ex. secrets/coordinator-key-passphrase)
#   EXPECTED_UID       (optionnel) uid qui doit posséder la passphrase — celui du
#                      user `pms` du conteneur moteur (1000). Vide = pas de contrôle.
#   ALLOW_REPLACE_KEY  (optionnel) "true" pour remplacer une enveloppe existante
#                      — DÉTRUIT la clé en service ; refusé par défaut.
# =============================================================================
set -euo pipefail

: "${TOOLS_CLI:?}" "${HOST_PMS_DIR:?}" "${CTR_PMS_DIR:?}" "${CTR_CONFIG:?}" "${PASSPHRASE_FILE:?}"
EXPECTED_UID="${EXPECTED_UID:-}"
ALLOW_REPLACE_KEY="${ALLOW_REPLACE_KEY:-false}"

say() { printf '   %s\n' "$*"; }
die() { printf '   ERROR: %s\n' "$*" >&2; exit 1; }

umask 077

# --- 1. Passphrase -----------------------------------------------------------
mkdir -p "$(dirname "$PASSPHRASE_FILE")"
if [ -s "$PASSPHRASE_FILE" ]; then
    say "passphrase: existing $PASSPHRASE_FILE kept"
else
    # 32 octets aléatoires → 44 caractères base64, sans saut de ligne.
    head -c 32 /dev/urandom | base64 | tr -d '\n' > "$PASSPHRASE_FILE"
    say "passphrase: generated $PASSPHRASE_FILE"
fi
chmod 600 "$PASSPHRASE_FILE"
if [ -n "$EXPECTED_UID" ]; then
    owner=$(stat -c %u "$PASSPHRASE_FILE" 2>/dev/null || stat -f %u "$PASSPHRASE_FILE")
    [ "$owner" = "$EXPECTED_UID" ] || die "passphrase owned by uid $owner, but the engine runs as uid $EXPECTED_UID: it could not read a 0600 file. Run the deploy as that user."
fi
export PMS_COORDINATOR_KEY_PASSPHRASE_FILE="$PASSPHRASE_FILE"

# --- 2. Sealed Coordinator key ----------------------------------------------
if [ -e "$HOST_PMS_DIR/node.key.enc" ] && [ "$ALLOW_REPLACE_KEY" != "true" ]; then
    die "$HOST_PMS_DIR/node.key.enc exists — refusing to replace the Coordinator key in service (set ALLOW_REPLACE_KEY=true only for a deliberate re-genesis)"
fi
# `--force` seulement si le remplacement est explicitement permis : sinon le
# refus de tools-cli (« refusing to overwrite a sealed key ») reste armé.
FORCE=""
[ "$ALLOW_REPLACE_KEY" = "true" ] && FORCE="--force"
# shellcheck disable=SC2086 # TOOLS_CLI est une commande multi-mots voulue.
$TOOLS_CLI gen-coordinator "$CTR_PMS_DIR/node.key.enc" "$CTR_PMS_DIR/coordinator.json" "$CTR_CONFIG" --sealed $FORCE
[ -s "$HOST_PMS_DIR/node.key.enc" ] || die "sealed key not written"
if grep -q '"private_key"\|"mnemonic"' "$HOST_PMS_DIR/coordinator.json"; then
    die "coordinator.json contains private material"
fi

# --- 2b. Node secrets (B4c) : X25519 + shard seeds, sealed apart -----------
# shellcheck disable=SC2086
$TOOLS_CLI export-node-secrets "$CTR_PMS_DIR/node.key.enc" "$CTR_PMS_DIR/node-secrets.enc"
[ -s "$HOST_PMS_DIR/node-secrets.enc" ] || die "node secrets not written"

# --- 3. Treasury list signed with the sealed key ----------------------------
[ -s "$HOST_PMS_DIR/treasury-wallets.json" ] || die "$HOST_PMS_DIR/treasury-wallets.json missing (generated on the operator machine, uploaded by deploy-mainnet.sh)"
# shellcheck disable=SC2086
$TOOLS_CLI treasury-sign "$CTR_PMS_DIR/node.key.enc" "$CTR_PMS_DIR/treasury-wallets.json"

# --- 4. No plain-text copy left behind ---------------------------------------
for f in node.key coordinator.key; do
    if [ -e "$HOST_PMS_DIR/$f" ]; then
        rm -f "$HOST_PMS_DIR/$f"
        say "removed legacy plain-text $HOST_PMS_DIR/$f"
    fi
done
if [ -d "$HOST_PMS_DIR/treasury-keys" ]; then
    rm -rf "$HOST_PMS_DIR/treasury-keys"
    say "removed legacy $HOST_PMS_DIR/treasury-keys/ (private keys belong on the operator machine)"
fi

say "Coordinator key sealed: $HOST_PMS_DIR/node.key.enc"
