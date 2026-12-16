#!/bin/bash
# =============================================================================
# Operator-local settings, loaded by the deploy / upgrade / debug scripts.
# =============================================================================
# The repository is public: it must not carry host addresses, SSH user names,
# SSH key file names or the location of key backups. Those live in a file the
# operator keeps OUTSIDE git, by default `~/.config/pms/deploy.env`
# (override with PMS_DEPLOY_ENV=/path/to/file).
#
# Variables read from that file (all optional):
#   PMS_VPS_USER        SSH user, used when no USER argument is given
#   PMS_SSH_KEY         SSH private key file, used when no SSH_KEY argument is given
#   PMS_KEY_BACKUP_DIR  folder where `--yes` deploys store / reuse the
#                       `pms-{testnet,mainnet}-*.json` key backups. When unset,
#                       the scripts fall back to the git-ignored `backups/` folder.
#
# Example deploy.env:
#   PMS_VPS_USER="deploy"
#   PMS_SSH_KEY="$HOME/.ssh/my_vps_key"
#   PMS_KEY_BACKUP_DIR="/path/to/external/drive/keys"
# =============================================================================

PMS_DEPLOY_ENV="${PMS_DEPLOY_ENV:-$HOME/.config/pms/deploy.env}"
if [ -f "$PMS_DEPLOY_ENV" ]; then
    # shellcheck source=/dev/null
    . "$PMS_DEPLOY_ENV"
fi

# Fails with a clear message when no SSH user was given on the command line
# and none is configured. Usage: require_vps_user "$VPS_USER"
require_vps_user() {
    if [ -z "$1" ]; then
        echo "No SSH user: pass USER as an argument or set PMS_VPS_USER in $PMS_DEPLOY_ENV" >&2
        exit 1
    fi
}
