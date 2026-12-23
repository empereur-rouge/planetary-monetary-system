//! Endpoint pour les informations de version du noeud.

use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};

use crate::api::AppState;

/// Version de l'API REST — à incrémenter à chaque modification des routes/formats.
/// v25 (v0.20.0) : `POST /admin/sft/classes` accepte `demurrage_bps_per_day` (≤10000) —
/// une classe SFT peut décoter ses UTXO comme un token (protocole 2.5).
/// v24 (v0.19.0) : semi-fongibles (SFT) — `POST /admin/sft/{classes,mint}` (admin)
/// + `GET /v1/sft/{classes,classes/{asset_id},collections/{collection}}` (public).
/// Une classe = asset fongible `"collection:class"` ; mint contraint par `max_supply`.
/// v23 (v0.18.1) : `POST /admin/governance/propose` accepte désormais le `tier` en
/// lowercase (`"operator"`) EN PLUS du PascalCase (`"Operator"`) — symétrie avec les
/// réponses publiques qui renvoient le palier en lowercase. Rétro-compatible.
/// v22 (v0.18.0) : nouvel endpoint **public** `GET /v1/governance/blocks` (journal
/// d'audit de TOUS les blocs DAG de gouvernance : proposal/enact/cancel avec leurs
/// block_ids). `/v1/governance/{pending,history}` exposent désormais aussi les
/// `proposal_block_id` / `enact_block_id` / `cancel_block_id` du cycle.
/// v21 (v0.17.0) : gouvernance P3 — nouvelle variante `ConfigUpdate::SetEmissionCorridor`
/// (couloir d'émission gouverné, palier Constitution) acceptée par `POST /admin/config`
/// et `POST /admin/governance/propose`. Le couloir (ceiling/floor/target/epoch) est
/// désormais modifiable par gouvernance timelock au lieu d'être boot-only.
/// v20 (v0.16.0) : gouvernance P2 — `POST /admin/governance/propose` applique
/// désormais le palier MINIMUM par paramètre (rejet `3071` si trop bas) et
/// l'asymétrie tighten/loosen (un resserrage a `enact_after == announced_at`,
/// timelock instantané ; un desserrage garde le délai plein du palier). Nouveau
/// code `5031` (MintDisabled) : le kill-switch `mint_enabled=false` fait échouer
/// les chemins de mint natif (on-ramp, conversion token→PMS, faucet) en 503.
/// `POST /admin/config` ne s'applique PLUS instantanément (P2c) : il forge un
/// `GovernanceProposal` (palier auto-assigné), appliqué immédiatement si
/// resserrage (200 `applied`), sinon proposition timelockée (202 `proposed`).
/// v19 (v0.15.0) : routes gouvernance timelock (plan §4) — `POST /admin/governance/{propose,enact,cancel}`
/// + `GET /v1/governance/{pending,history}` (public).
/// v18 (v0.14.0) : nouvelle route `POST /v1/wallet/token/burn` (burn de token
/// owner-signé, plan §3.1 voie B) + nouveau `PlainPayload::TokenBurn`
/// (DAG_VERSION 3.3.0).
/// v17 (v0.13.0) : nouvelle route `POST /admin/onramp` (voie A fiat→PMS, mint
/// natif sous budget d'émission partagé, plan §3.1) ; nouveau code d'erreur
/// `5030` (EmissionBudgetExhausted) sur les chemins de mint gatés.
/// v14 (audit H-5, v0.9.2) : les endpoints de restauration de wallet passent de
/// `/v1/wallet/restore/{mnemonic,private-key}` (API-key) à
/// `/admin/wallet/restore/{mnemonic,private-key}` (admin-gated). L'ancien
/// chemin renvoie 404.
/// v13 (audit sécurité v0.9.0) : `POST /v1/wallet/tx/send` exige des unlocks
/// valides (401 sinon) et la conservation par asset ; `POST /submit/block`
/// rejette les tx sans autorisation de dépense et les block ids non canoniques.
/// v26 (audit sécurité 2026-06, cause A) : `POST /wallet/tx/send` et
/// `POST /v1/wallet/send-simple` valident désormais le plaintext via la MÊME
/// fonction que le hot-path (gel compliance, time-locks, MultiSig/HashLock,
/// dédup d'inputs anti-inflation, conservation) — une tx invalide est rejetée
/// (400) au lieu d'être emballée chiffrée et appliquée.
/// v27 (audit sécurité 2026-06, cause A-bis) : `POST /submit/block`,
/// `POST /wallet/tx/send` et `POST /v1/wallet/send-simple` rejettent de façon
/// fiable les **double-dépenses concurrentes** (claim atomique des inputs avant
/// application du delta) — ferme un TOCTOU validate→apply.
/// v28 (audit rang 2 — frais brûlés à la source) : `/v1/tx/prepare` ne renvoie
/// plus d'output de frais ; `/wallet/tx/send` & `/v1/wallet/send-simple` brûlent
/// le frais de gas (`in − out`) au lieu de l'envoyer au coordinateur. Le frais
/// implicite doit couvrir le minimum (sinon `insufficient fees`).
/// v29 (audit rang 3 — B2) : l'enregistrement de contrat (`/admin/contracts`)
/// rejette une action `AccumulateRefund` en PMS natif (`asset_id=None`) —
/// l'émission native ne passe jamais par un refund de contrat (anti mint illimité).
/// v30 (audit rang 3 — B3) : `POST /submit/block` rejette un `BridgeMint` qui
/// rejoue un `lock_block_id` déjà minté (anti-replay durable, CF `bridge_consumed`)
/// — ferme une inflation par re-soumission de bridge mint.
/// v31 (audit rang 3 — B3 réconciliation cross-ledger) : `POST /submit/block`
/// réconcilie un `BridgeMint` avec son `BridgeLock` source (montant == verrouillé,
/// asset, destinataire, ledger destination) — rejette sur-émission, vol,
/// lock inexistant, ou mauvais ledger destination.
/// v32 (protocole 2.7 — marketplace) : nouvel endpoint `POST /v1/market/settle`
/// (règlement atomique vente/revente + royalty enforced consensus) ; champs
/// `royalty_bps`/`royalty_beneficiary` ajoutés à `POST /admin/tokens/create` et
/// `POST /admin/sft/classes`.
/// v33 (protocole 2.7 — royalty mutable) : nouvel endpoint `POST /admin/royalty`
/// (redirige/modifie le bénéficiaire ou le taux de royalty d'un asset existant).
/// v34 (protocole 2.7 — royalty co-signée) : `/admin/royalty` remplacé par
/// `POST /v1/royalty/prepare` + `POST /v1/royalty/update` (API-key, PAS admin) —
/// autorisés par la SIGNATURE du bénéficiaire courant (custodial ou pré-signée).
/// v35 (revue marketplace — D1) : `POST /v1/market/settle` et
/// `POST /v1/royalty/{prepare,update}` renvoient désormais des erreurs au format
/// `ApiError` à **code numérique stable** (`{"code":NNNN,"message":...}`) au lieu
/// de `{"error":"..."}` ad hoc. Nouveau code `1050` (Forbidden — clé fournie ≠
/// bénéficiaire courant, 403). Un rejet consensus (royalty/settlement) mappe sur
/// `3070` (Conflict, 409).
/// v36 (v0.30.0 — fee distribution) : `POST /admin/distribute_fees` et la tâche
/// périodique créditent désormais la **part producteur du coordinateur**
/// (`coordinator_fee_percent`, 65 % après la coupe treasury) au wallet du
/// coordinateur au lieu de la rediriger vers la treasury. Format de requête/réponse
/// inchangé — seul le comportement de routage des fonds change.
/// v37 (v0.30.1 — durcissement sécurité) : `POST /v1/nft/mint` est create-only
/// (409 si le token existe) ET exige une **autorité d'émission** sur le chemin
/// API-key (`creator_pubkey_hex` + `creator_signature_b64` d'un coordinateur /
/// admin-signer / owner de ledger) — anti vol de NFT par re-mint + anti farming
/// de contrat burn-refund. `/v1/register`, `/v1/heartbeat`, `/v1/peers/connect`
/// passent derrière `require_local_or_admin`. `/internal/*` retiré du routeur
/// public. `require_api_key` fail-closed en mainnet si aucune clé n'est provisionnée.
/// v38 (v0.30.1 — auth crypto node registry) : `POST /v1/register` et
/// `/v1/heartbeat` acceptent une **preuve de possession de `node_pk`** (champs
/// `ts_ms` + `signature_b64` sur `node_register_signing_message`) en plus du token
/// admin — un pair peut s'auto-inscrire sans le token opérateur. Anti-rejeu
/// (fraîcheur ±5 min + monotonie sur `ts_ms`) + cap anti-DoS. `peers/connect`
/// reste opérateur-only.
/// v39 (protocole 2.8 — provisionnement custodial) : nouvelles routes /v1
/// (API-key, PAS admin) `POST /v1/sft/classes`, `POST /v1/tokens/create`,
/// `POST /v1/{sft,tokens}/mint`, `POST /v1/{sft,tokens}/mint/prepare`. Créer/mint
/// un token OU une classe SFT capée + royalty autorisé par la clé du CRÉATEUR /
/// `mint_authority` (custodiale ou pré-signée), SANS token admin partagé. Nouveau
/// scope API-key `"sft"`. Nouveau `PlainPayload::CustodialMint` (DAG_VERSION 3.15.0).
/// v40 (régression #1a — fonds « piégés ») : `send-simple`, `market/settle` et
/// `wallet/token/burn` unissent désormais les formes d'adresse-propriétaire du
/// dépensier (bech32m canonique + pubkey secp hex « forme SDK ») pour la
/// coin-selection (`select_utxos_multi`), et `validate_settlement` attribue les
/// flux par IDENTITÉ d'adresse. Des fonds mintés vers la pubkey hex — jusque-là
/// indépensables/invendables (`3001`) — redeviennent dépensables. Aucune
/// modification du format des requêtes/réponses ; seul le comportement change
/// (DAG_VERSION 3.15.0 → 3.16.0). v40 couvre aussi (même feature) : (a) le
/// **garde-fou de rejet** des adresses `to`/`owner_address` non canoniques au
/// mint/send/faucet/on-ramp/NFT (`ApiError::InvalidAddress` / `2010` — une
/// pubkey tronquée ou un typo de checksum bech32m est rejeté AVANT de forger un
/// bloc, plutôt que de piéger les fonds) ; (b) le nouvel endpoint
/// `POST /v1/wallet/canonical-address` (dérive l'adresse bech32m canonique + les
/// pubkeys d'une clé privée, aucun secret en réponse) pour que les clients
/// mintent directement vers la forme canonique.
/// v41 (P5) : `POST /v1/balance` accepte un champ optionnel `public_key_hex` →
/// le solde **unit les formes-propriétaire** (adresse interrogée + pubkey hex),
/// levant l'asymétrie « dépensable mais invisible ». Rétro-compatible (champ
/// absent = comportement historique, une seule forme).
/// v42 (protocole 2.9 phase 0) : l'assiette du frais de protocole est restreinte
/// aux outputs NATIFS — un transfert / mint / bridge de token custom n'est plus
/// taxé sur ses unités de token converties en PMS. `POST /v1/estimate-fee`
/// renvoie donc un `fee` différent pour toute requête portant un `asset_id`, et
/// intègre désormais le multiplicateur de congestion (jusque-là code mort).
/// v43 (protocole 2.9 phase 1) : politique de sponsorisation du gaz par asset —
/// `GET /v1/sponsor/policy/{asset_id}` (public), `POST /v1/sponsor/policy` et
/// `/prepare` (API-key, autorisés par la SIGNATURE du `creator`, PAS admin).
/// Les 4 endpoints de création de token / classe SFT acceptent en plus
/// `gas_sponsor_mode`, `gas_rate` et `sponsor_limits`. Nouveau
/// `PlainPayload::SponsorPolicyUpdate` (DAG_VERSION 3.17.0).
/// v44 (protocole 2.9 phase 2) : réserve de gaz adossée —
/// `POST /v1/sponsor/deposit` (API-key, PAS admin : les inputs sont signés par
/// le déposant) et `GET /v1/sponsor/pool/{asset_id}` (public, pour que
/// l'invariant de réserve soit vérifiable par tous). Nouveau
/// `PlainPayload::SponsorDeposit` (DAG_VERSION 3.18.0).
/// v45 (protocole 2.9 P2e) : le gas pool **per-ledger** est retiré —
/// `POST /admin/gas-pool/{deposit,withdraw}` et `GET /v1/gas-pool/{ledger_id}`
/// renvoient 404, et le code d'erreur `5010` (GasPoolEmpty) n'existe plus. Son
/// crédit n'était adossé à aucun PMS ; il est remplacé par la réserve PAR ASSET
/// à contrepartie UTXO vérifiable (`GET /v1/sponsor/pool/{asset_id}`).
/// v46 (protocole 2.9 phase 3) : `PlainPayload::SponsorSettle` + tâche de
/// règlement — `GET /v1/sponsor/pool/{asset_id}` voit désormais `settled` et
/// `settleable` évoluer (DAG_VERSION 3.19.0).
/// v47 (protocole 2.9 phase 4) : **plafond journalier** appliqué au consensus et
/// pré-contrôlé côté serveur. Nouveau code `5012` `SponsorQuotaExceeded` (429),
/// distinct de `5011` (503, réserve vide) : « réessaie demain » n'est pas
/// « l'émetteur n'a plus d'argent ». `GET /v1/sponsor/pool/{asset_id}` expose
/// `window_spent` et `window_start_ms`.
/// v48 (protocole 2.9 phase 3b) : `POST /v1/sponsor/withdraw` et
/// `/v1/sponsor/withdraw/prepare` — le `creator` récupère ses dépôts, borné par
/// `withdrawable` (calculé sur `consumed`, JAMAIS sur `settled`), autorisé par
/// sa signature détachée à compteur monotone. Nouveau
/// `PlainPayload::SponsorWithdraw` (DAG_VERSION 3.20.0).
///
/// v57 (0.35.0 phase A2) : profil de lancement. `GET /v1/config` expose
/// `launch_profile` et `features` ; `POST /admin/governance/propose` et
/// `POST /admin/config` acceptent `SetLaunchProfile` / `SetFeature` ; nouveau code
/// `3073` `FeatureForbidden` (403) quand `closed_loop` interdit l'interrupteur.
///
/// v58 (0.35.0 phase A3) : `POST /admin/onramp` refuse selon l'interrupteur
/// `fiat_onramp` (`3073` sous `closed_loop`, nouveau `3074` `FeatureDisabled` en
/// profil `open`) ; `POST /admin/faucet` est refusé en mainnet et sous
/// `closed_loop` (nouveau `3075` `FaucetUnavailable`, au lieu d'un JSON ad hoc
/// sur mainnet) ; `PlainPayload::Mint` porte `claim`.
///
/// v59 (0.35.0 phase A4) : `POST /v1/market/settle` d'un actif qui n'est pas une
/// classe SFT passe par l'interrupteur `fungible_market` (`3073` sous
/// `closed_loop`, `3074` en `open` éteint) ; `/submit/block` rejette un
/// `BridgeLock` vers un ledger non enregistré.
///
/// v60 (0.35.0) : `POST /admin/ledgers/create` fait entrer le nouveau ledger en
/// `closed_loop` si le main y est, renvoie `ledger.launch_profile`, et répond
/// `500` si cet alignement échoue ; `/l/{id}/v1/config` d'un ledger custom
/// suit le profil du main.
///
/// v61 (0.35.0 phase A5) : sous `closed_loop`, toute lecture hors
/// `/livez`, `/live`, `/healthz`, `/ready`, `/v1/governance/{pending,history}`
/// et `/v1/acceptors` exige une clé API (`1001`) ; le registre brut
/// (`/v1/blocks/*`, `/v1/transaction/*`, `/blocks/stream`, `/v1/history/*`)
/// exige le scope `ledger_read` (`1040`) ; les données d'une adresse
/// (`/v1/wallet/{a}/{utxos,nfts,activity…}`, `/v1/activity/stream`,
/// `/v1/balance`, `/wallet/{balance,history}`, `/v1/tx/prepare`) exigent la
/// preuve du propriétaire `X-PMS-Owner-{Pubkey,Ts,Sig}` (`1060` absente) ou
/// `ledger_read`. Profil `open` inchangé.
///
/// v62 (0.35.0 phase A6) : limites de transfert gouvernées. Un transfert
/// refusé par une limite (plafond, nombre du jour, délai d'adresse neuve)
/// renvoie `429` `{"code": 5040}` sur `/v1/wallet/tx/send`,
/// `/v1/wallet/send-simple`, `/submit/block` et `/v1/market/settle` ;
/// `GET /v1/config` expose `transfer_limits`.
///
/// v63 (0.35.0 phase A8) : `POST /admin/compliance/reverse` rend les inputs
/// d'origine MOINS ce que la transaction inversée a brûlé (le consensus exige
/// la conservation sous `closed_loop`), et répond `422` (au lieu de `500`)
/// quand un input vient d'un bloc chiffré dont l'émetteur n'est pas lisible.
/// Bridge : `POST /admin/bridge/transfer` fait payer `amount + fee` (frais
/// brûlé dans le lock, rendu de monnaie à l'émetteur), sa réponse porte `fee`,
/// un mint refusé après le lock renvoie `503` `{"code": 3076}` ; nouvelle route
/// `POST /admin/bridge/retry`.
///
/// v64 (0.36.0 phase B1) : règlement des gains de jeu — `POST
/// /v1/game/settle/prepare` (message à signer), `POST /v1/game/settle` (lot
/// signé → bloc `GameSettle`), `GET /v1/game/budget` ; nouveaux codes `5041`
/// (budget du jour épuisé) et `5042` (plafond d'un joueur). Retrait de
/// l'ancien chemin (B1c) : `POST /admin/contracts` (et `PUT`, `simulate`)
/// refuse toute action `AccumulateRefund` (`400`), `POST /admin/contracts` et
/// `simulate` refusent le trigger `OnNftBurn` (`400`), une simulation
/// `NftBurn` répond `matched: false`, `GET /v1/fee_pool` ne porte plus
/// `total_burn_refunds` ni `burn_refund_count`. Gouvernance d'un ledger custom
/// (B1d) : `POST /l/{id}/admin/governance/{propose,enact/{id},cancel/{id}}`.
///
/// v65 (0.36.0 phase B1e) : `POST /admin/consolidate-utxos` sélectionne au plus
/// `4 × max_inputs` UTXOs (≥ 256) au lieu de parcourir toute l'adresse ; un
/// UTXO verrouillé dans le temps n'est plus sélectionné. Réponse inchangée.
///
/// v66 (0.37.0 phase B4b) : `GET /v1/supply` → `admin_balance` est le solde du
/// Coordinator (sur le Coordinator : sa propre adresse, rotations comprises ;
/// ailleurs `[admin].wallet_addresses[0]`) — il valait toujours 0, le fichier
/// `admin_wallet_file` n'étant pas lisible comme `Wallet`. `GET
/// /v1/coordinator/info` publie la clé Coordinator **en vigueur** (rotations
/// comprises) : le Coordinator publie ses propres clés ; un suiveur publie la
/// clé reconnue par son consensus et une `x25519_pubkey` vide quand elle n'est
/// plus celle du TOML.
///
/// v67 (0.37.0 phase B4e) : autorité froide. Une fois un ensemble
/// d'approbateurs installé sur un ledger, un acte privilégié sans approbation
/// (`POST /admin/governance/propose` qui desserre ou installe un ensemble,
/// `/admin/compliance/{seize,reverse}`, `/admin/ledgers/{id}/transfer-ownership`,
/// `/admin/acceptors` qui ajoute, `/admin/bridge/{transfer,retry}` pour le
/// mint) répond `409 {"code": 3078, "request_id": …}` ; des approbations
/// refusées répondent `422 {"code": 3079}`. Nouvelles routes `GET
/// /admin/authority/requests`, `GET /admin/authority/requests/{id}` (le
/// document à approuver) et `POST /admin/authority/submit` (le document
/// complété → l'acte, `200` avec `block_id`).
///
/// v68 (0.38.0 phase B7b) : `POST /wallet/tx/send`, `POST /v1/tx/prepare` et le
/// refus de validation de `send-simple` répondent avec un code stable
/// (`{"code", "message"}`) au lieu d'un JSON ad hoc : `2020` montant, `2050`
/// déséquilibre, `3001` solde insuffisant (vague : le solde de `from` n'est plus
/// renvoyé), `3060` gel, `3080` input dépensé / inconnu / dupliqué, `3081`
/// time-lock, `3082` destinataire non accepteur, `3083` frais insuffisant (montants
/// internes), `3084` autre règle, `4001` signature / condition de dépense. Les
/// statuts changent en conséquence (`409`, `422`, `401` au lieu de `400`).
/// Nouvel alias `POST /v1/wallet/tx/send` (le chemin du SDK, qui recevait 404).
/// B7d : `2041` (`413`) pour une transaction au-delà des plafonds
/// `max_inputs` / `max_outputs` / `max_tx_bytes` ; un montant au-delà de
/// `10^18` sur `tx/prepare`, `estimate-fee` et send-simple est un `400/2020` (send-simple répond aussi `2020` à un montant mal formé ou ≤ 0, au lieu de `{"error"}`)
/// (il faisait paniquer le calcul des frais : `500`) ; un frais de contrat
/// incalculable pour ce montant aussi. `POST /admin/consolidate-utxos` borne
/// `max_inputs` au plafond du consensus (au lieu de 256).
///
/// v69 (0.39.0 phase B5) : preuve de passif. `GET /v1/liabilities/latest`
/// (toujours publique, même sous `closed_loop`) rend le dernier engagement
/// signé (racine, total et nombre de feuilles par actif) ; `404/3040` sans
/// snapshot qui en porte un. `GET /v1/wallet/{address}/liabilities/proof`
/// (lecture de propriétaire sous `closed_loop`) rend les preuves d'inclusion
/// de l'adresse. `/v1/reserves/latest` et `POST /admin/reserves/snapshot`
/// renvoient aussi le champ `liabilities`.
///
/// v70 (0.40.0, restes de B7) : un bloc ou une transaction refusé par la
/// nouvelle forme des outputs répond `2010` (adresse qu'aucune clé ne dépense)
/// ou `2020` (montant au-delà de 10^18 ou mal formé) au lieu du code générique
/// du handler ; `/wallet/tx/send` répond `2010` pour une adresse de sortie de ce
/// genre. Un gel atteint aussi les clés d'un ensemble MultiSig et les clés qui
/// signent (`3060`).
///
/// v71 (0.40.0 phase B3b) : politiques de récompense aux détenteurs.
/// `POST /v1/holder-rewards/policy/prepare` (message que le `creator` signe,
/// version engagée, jour d'effet), `POST /v1/holder-rewards/policy` (forge un
/// `HolderRewardPolicySet` ; clé custodiale ou signature pré-calculée) et
/// `GET /v1/holder-rewards/{asset_id}` (public : calendrier, politique en
/// vigueur, couloir, interrupteur). Codes : `3073` sous `closed_loop`, `3074`
/// interrupteur éteint, `3085` hors couloir ou sans couloir, `3086` autre refus
/// (pas de jour du DAG, rien à changer), `4001` signature, `1050` pas le
/// `creator`. `GET /v1/config` porte `holder_rewards_corridor` et
/// `native_holder_rewards` quand ils sont posés.
///
/// v72 (0.40.0 phases B3b→B3e) : le payload `HolderRewardPolicySet` porte
/// `valid_until_day` (signé ; `prepare` propose le jour + 7). Lectures :
/// `GET /v1/holder-rewards/{asset_id}` ajoute `closures` (les 10 dernières) et
/// `outstanding` (dus non réglés) ; `GET /v1/holder-rewards` (politique du PMS
/// natif, `voted` = valeur gouvernée) ; `GET /v1/wallet/{address}/holder-rewards`
/// (blocages indexés et dus de l'adresse, lecture de propriétaire sous
/// `closed_loop`). Un `HolderRewardPayout` soumis brut est refusé en `5031`
/// sous kill-switch, `3086` sinon.
pub const API_VERSION: u32 = 72;

/// Réponse pour GET /v1/version
#[derive(Debug, Serialize, Deserialize)]
pub struct VersionResponse {
    /// Version du logiciel (Cargo.toml)
    pub software_version: String,
    /// Version du protocole DAG (SemVer, stockée dans RocksDB)
    pub dag_version: String,
    /// Version du schéma RocksDB (entier)
    pub schema_version: i64,
    /// Version du protocole P2P
    pub protocol_version: u32,
    /// Version de l'API REST (entier)
    pub api_version: u32,
}

/// GET /v1/version
///
/// Retourne toutes les informations de version du noeud.
pub async fn get_version(State(st): State<AppState>) -> (StatusCode, Json<VersionResponse>) {
    let software_version = env!("CARGO_PKG_VERSION").to_string();
    let dag_version = st
        .store
        .get_dag_version()
        .await
        .unwrap_or_else(|_| "1.0.0".to_string());
    let schema_version = st.store.get_version().await.unwrap_or(0);
    let protocol_version = st.settings.network.protocol_version;

    (
        StatusCode::OK,
        Json(VersionResponse {
            software_version,
            dag_version,
            schema_version,
            protocol_version,
            api_version: API_VERSION,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_version_response_serialization() {
        let response = VersionResponse {
            software_version: "0.1.3".to_string(),
            dag_version: "1.0.0".to_string(),
            schema_version: 5,
            protocol_version: 1,
            api_version: API_VERSION,
        };

        let json = serde_json::to_string_pretty(&response).unwrap();
        println!("Version API response JSON:\n{json}");

        let parsed: VersionResponse = serde_json::from_str(&json).unwrap();
        println!(
            "Parsed back: software={}, dag={}, schema={}, protocol={}, api={}",
            parsed.software_version,
            parsed.dag_version,
            parsed.schema_version,
            parsed.protocol_version,
            parsed.api_version
        );

        assert_eq!(parsed.software_version, "0.1.3");
        assert_eq!(parsed.dag_version, "1.0.0");
        assert_eq!(parsed.schema_version, 5);
        assert_eq!(parsed.protocol_version, 1);
        // Pin the LITERAL (not `API_VERSION` vs itself): any bump of API_VERSION
        // must consciously update this assertion + the CHANGELOG. The real
        // GET /v1/version handler is exercised in tests/version_endpoint.rs.
        // v0.11.0: 15 → 16 (faucet locked_until + champs collateral_* sur
        // /admin/tokens/create — mint collatéralisé 2.3 v2).
        // v0.13.0: 16 → 17 (POST /admin/onramp voie A + code 5030).
        // v0.14.0: 17 → 18 (POST /v1/wallet/token/burn + PlainPayload::TokenBurn).
        // v0.15.0: 18 → 19 (gouvernance timelock routes).
        // v0.16.0: 19 → 20 (gouvernance P2 : palier-min + asymétrie sur propose).
        // v0.17.0: 20 → 21 (gouvernance P3 : ConfigUpdate::SetEmissionCorridor).
        // v0.18.0: 21 → 22 (GET /v1/governance/blocks + block_ids dans pending/history).
        // v0.18.1: 22 → 23 (propose accepte tier lowercase).
        // v0.19.0: 23 → 24 (semi-fongibles SFT : routes /admin/sft + /v1/sft).
        // v0.20.0: 24 → 25 (SFT demurrage : champ demurrage_bps_per_day sur create).
        // v0.22.0: 25 → 26 (audit cause A : /wallet/tx/send & /v1/wallet/send-simple
        //          valident le plaintext — gel/time-lock/MultiSig/dédup/conservation).
        // v0.23.0: 26 → 27 (audit cause A-bis : rejet fiable des double-dépenses
        //          concurrentes — claim atomique avant apply, ferme un TOCTOU).
        // v0.24.0: 27 → 28 (audit rang 2 : frais brûlés à la source — prepare sans
        //          output de frais, /wallet/tx/send & send-simple brûlent in−out).
        // v0.24.2: 28 → 29 (audit rang 3/B2 : /admin/contracts rejette les refunds
        //          AccumulateRefund en PMS natif — anti mint natif illimité).
        // v0.25.0: 29 → 30 (audit rang 3/B3 : /submit/block rejette un BridgeMint
        //          rejouant un lock déjà consommé — anti-replay durable).
        // v0.26.0: 30 → 31 (audit rang 3/B3 : réconciliation cross-ledger du
        //          BridgeMint avec son BridgeLock — montant/asset/destinataire/ledger).
        // v0.27.0: 31 → 32 (protocole 2.7 : POST /v1/market/settle + champs royalty
        //          sur tokens/create & sft/classes).
        // v0.28.0: 32 → 33 (protocole 2.7 : POST /admin/royalty — royalty mutable
        //          post-mint).
        // v0.29.0: 33 → 34 (protocole 2.7 : /v1/royalty/{prepare,update} co-signés
        //          par le bénéficiaire courant ; /admin/royalty retiré).
        // v0.29.0 (revue D1): 34 → 35 (market/royalty renvoient ApiError à code
        //          stable ; nouveau code 1050 Forbidden). Toujours dans le cycle
        //          non-publié 0.29.0 — l'API 34 n'a jamais été released.
        // v0.30.0: 35 → 36 (fee distribution crédite la part producteur du
        //          coordinateur au lieu de la rediriger vers la treasury).
        // v0.30.1: 36 → 37 (durcissement sécurité : nft/mint create-only +
        //          signature d'émetteur ; node routes gated ; /internal retiré
        //          du public ; api-key fail-closed en prod).
        // v0.30.1: 37 → 38 (auth crypto node registry : /v1/register &
        //          /v1/heartbeat acceptent une signature de node_pk).
        // v0.31.0: 38 → 39 (protocole 2.8 : provisionnement custodial —
        //          /v1/{sft/classes,tokens/create,{sft,tokens}/mint[/prepare]} ;
        //          scope "sft" ; PlainPayload::CustodialMint).
        // v0.32.0: 39 → 40 (fonds « piégés » hex↔bech32m : coin-selection +
        //          settlement/burn par identité ; garde-fou de rejet au mint ;
        //          POST /v1/wallet/canonical-address) puis
        //          40 → 41 (P5 : champ optionnel public_key_hex sur /v1/balance
        //          → solde unifié par forme d'adresse).
        // v0.33.0: 41 → 42 (protocole 2.9 phase 0 : l'assiette du frais de
        //          protocole est restreinte aux outputs NATIFS — un transfert de
        //          token custom ne paie plus 3 % de son montant en unités de
        //          token converti en PMS ; POST /v1/estimate-fee renvoie donc un
        //          `fee` différent pour une requête portant un `asset_id`. Le
        //          multiplicateur de congestion est appliqué aux cotations).
        // v0.33.0: 42 → 43 (protocole 2.9 phase 1 : GET /v1/sponsor/policy/{asset_id},
        //          POST /v1/sponsor/policy[/prepare], + champs gas_sponsor_mode /
        //          gas_rate / sponsor_limits acceptés par les 4 endpoints de
        //          création de token et de classe SFT).
        // v0.33.0: 43 → 44 (protocole 2.9 phase 2 : POST /v1/sponsor/deposit +
        //          GET /v1/sponsor/pool/{asset_id} ; PlainPayload::SponsorDeposit).
        // v0.33.0: 44 → 45 (protocole 2.9 P2e : retrait du gas pool per-ledger —
        //          POST /admin/gas-pool/{deposit,withdraw} et
        //          GET /v1/gas-pool/{ledger_id} SUPPRIMÉS, code 5010 retiré).
        // v0.33.0: 45 → 46 (protocole 2.9 phase 3 : PlainPayload::SponsorSettle
        //          + tâche de règlement ; GET /v1/sponsor/pool expose `settled`
        //          et `settleable` qui bougent désormais).
        // v0.33.0: 46 → 47 (protocole 2.9 phase 4 : plafond journalier appliqué,
        //          code 5012 SponsorQuotaExceeded rendu au client, champs
        //          `window_spent`/`window_start_ms` sur GET /v1/sponsor/pool).
        // v0.33.0: 47 → 48 (protocole 2.9 phase 3b : POST /v1/sponsor/withdraw
        //          et /withdraw/prepare, PlainPayload::SponsorWithdraw).
        // v0.33.0: 48 → 49 (classification : les mouvements de réserve
        //          apparaissent dans GET /v1/wallet/{addr}/activity).
        // v0.33.0: 49 → 50 (le cache d'activité est désormais invalidé sur
        //          BlockPersisted — l'activité n'est plus périmée jusqu'à 30 s).
        // v0.33.0: 50 → 51 (protocole 2.9 P4b : allowlist de sponsorisation —
        //          POST /v1/sponsor/allowlist{,/prepare},
        //          GET /v1/sponsor/allowlist/{asset_id},
        //          PlainPayload::SponsorAllowlistUpdate ; quota par adresse
        //          appliqué, code 5012 rendu aussi pour ce motif).
        // v0.33.0: 51 → 52 (protocole 2.9 P2f : `market_settle` ne waive plus
        //          le frais — il refuse en 5011 quand aucune réserve ne couvre ;
        //          GET /v1/sponsor/allowlist/{asset_id} répond 404 sur un asset
        //          inconnu au lieu d'un « 200 count:0 » ; les mutations de
        //          politique apparaissent dans l'activité du pool).
        // v0.34.0: 52 → 56 (protocole 2.10 phases 2–5 : surface custodiale
        //          fermée en mode restreint (code 3072), registre d'accepteurs
        //          POST /admin/acceptors + GET /v1/acceptors, gravure
        //          /v1/asset/transfer-policy{,/prepare}, plafond d'accepteurs).
        // v0.35.0: 56 → 57 (profil de lancement : SetLaunchProfile / SetFeature,
        //          champs launch_profile / features dans GET /v1/config, code 3073).
        // v0.35.0: 57 → 58 (A3 : on-ramp 3073/3074, faucet dev-only 3075,
        //          `PlainPayload::Mint.claim`).
        // v0.35.0: 58 → 59 (A4 : market/settle fongible derrière
        //          `fungible_market`, BridgeLock vers ledger interne seulement).
        // v0.35.0: 59 → 60 (ledgers custom alignés sur closed_loop, création de
        //          ledger renvoie `launch_profile`).
        // v0.35.0: 60 → 61 (A5 : lectures gardées sous closed_loop, scope
        //          ledger_read, preuve de propriétaire, code 1060).
        // v0.36.0: 64 → 65 (B1e : consolidation à sélection bornée).
        // v0.37.0: 65 → 66 (B4b : admin_balance réel, coordinator/info sur la clé en vigueur).
        // v0.37.0: 66 → 67 (B4e : autorité froide, 3078/3079, /admin/authority/*).
        // v0.38.0: 67 → 68 (B7b : codes stables sur wallet/tx/send, tx/prepare, send-simple).
        // v0.39.0: 68 → 69 (B5 : /v1/liabilities/latest, …/liabilities/proof).
        // v0.40.0: 69 → 70 (B7h : 2010/2020 au consensus) ; 70 → 71 (B3b :
        //          /v1/holder-rewards/*, 3085/3086) ; 71 → 72 (B3e : lectures
        //          des clôtures, dus, blocages ; `valid_until_day`).
        assert_eq!(parsed.api_version, 72);
    }
}
