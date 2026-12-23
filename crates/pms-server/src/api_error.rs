//! Stable error codes for the PMS HTTP API (v0.7.24).
//!
//! Every error returned by an API handler should ultimately surface as
//! an `ApiError`. Each variant carries:
//!
//!   - **A stable numeric `code`** — part of the public wire contract.
//!     SDK clients branch on the code, not on the message string. Codes
//!     are 4-digit integers grouped by category:
//!     * `1xxx` — auth / authz
//!     * `2xxx` — request validation (specific publicly — no info leak)
//!     * `3xxx` — state / business logic (vague public)
//!     * `4xxx` — crypto / security (vague public — anti-enumeration)
//!     * `5xxx` — resource / quota (vague public)
//!     * `9xxx` — internal / unexpected
//!
//!   - **A vague public message** for state/auth/crypto categories so
//!     attackers can't enumerate engine state through error strings.
//!     ("Operation failed" vs "insufficient balance addr=ABC requested=10
//!     available=3"). Validation errors stay specific because they help
//!     legitimate clients without leaking sensitive details.
//!
//!   - **Internal context** (addresses, amounts, signature failure
//!     reasons) attached to the variant. Logged via `tracing::warn!` /
//!     `tracing::error!` with `target: "api_error"` and `code` field —
//!     visible to operators, never to clients.
//!
//! Adding a new code is **additive** (stable contract). Renumbering or
//! removing a code is a **breaking** change for SDK consumers — bump
//! `API_VERSION` in `api_fn::version` and document in CHANGELOG.
//!
//! # Wire format
//!
//! ```json
//! {
//!     "code": 3001,
//!     "message": "Operation failed"
//! }
//! ```
//!
//! Some variants add extra fields for SDK ergonomics — e.g. `ReadOnly`
//! preserves the legacy `error/reason/retry_after_seconds` fields and
//! attaches a `Retry-After: 30` header so existing clients keep working
//! through the migration.

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

/// Every error category and variant in the public API. See module-
/// level docs for the numbering scheme.
#[derive(Debug, Clone)]
pub enum ApiError {
    // ── 1xxx auth / authz ──────────────────────────────────────────
    /// 1001 — `Authorization` / `X-Admin-Token` / `X-API-Key` header
    /// missing.
    MissingAuth,
    /// 1002 — Token / API key was supplied but didn't match.
    InvalidAuth,
    /// 1010 — Endpoint requires admin privileges; caller has API-key
    /// scope but no admin token.
    AdminRequired,
    /// 1020 — Engine is in read-only mode (resource pressure or
    /// operator-armed). Carries the reason for the SDK to branch on
    /// (memory / disk / rocksdb / manual).
    ReadOnly { reason: &'static str },
    /// 1030 — Caller IP not in the configured admin allowlist.
    IpNotAllowed { ip: String },
    /// 1040 — API key valid but lacks the scope required by the route.
    InsufficientScope {
        required: String,
        granted: Vec<String>,
    },
    /// 1050 — Caller is authenticated but not authorized for THIS specific
    /// action: the presented key/identity is not the party the operation
    /// requires (e.g. a royalty change where the provided custodial key is
    /// not the current royalty beneficiary). Distinct from `AdminRequired`
    /// (privilege tier) — this is a per-resource ownership/authorizer check.
    /// Public message stays vague; the internal `reason` is logged.
    Forbidden { reason: String },
    /// 1060 — Sous le profil `closed_loop`, la route sert les données d'une
    /// adresse : il faut une preuve de son propriétaire (en-têtes
    /// `X-PMS-Owner-{Pubkey,Ts,Sig}`) ou une clé d'opérateur `ledger_read`
    /// (0.35.0 A5, cf. `api::read_gate`). Message public explicite : il dit au
    /// client QUOI fournir, sans rien révéler de l'adresse.
    OwnerProofRequired,

    // ── 2xxx request validation (specific public OK) ──────────────
    /// 2001 — JSON body malformed or didn't parse against the
    /// handler's schema.
    MalformedJson(String),
    /// 2010 — Address has wrong format / wrong HRP / bad bech32
    /// checksum.
    InvalidAddress { addr: String },
    /// 2020 — Amount out of range, negative, or wrong format.
    InvalidAmount { reason: String },
    /// 2030 — A required field is missing or has an invalid value.
    InvalidField { field: &'static str, reason: String },
    /// 2040 — Body / parameter exceeded a configured size limit.
    TooLarge { kind: &'static str, limit: u64 },
    /// 2041 — The transaction has more inputs or outputs, or more bytes, than
    /// the protocol allows (`[validation].max_inputs / max_outputs /
    /// max_tx_bytes`, 0.38.0 B7d).
    TransactionTooLarge { reason: String },
    /// 2050 — The transaction's amounts do not balance per asset, or an amount
    /// is malformed (0.38.0 B7b). Specific public message, the detail is logged.
    UnbalancedTransaction { reason: String },

    // ── 3xxx state / business (vague public) ──────────────────────
    /// 3001 — Source has insufficient balance for the requested
    /// transfer / fee / mint / burn. Internal log carries the full
    /// address + asset + requested + available.
    InsufficientBalance {
        addr: String,
        asset_id: Option<String>,
        requested: String,
        available: String,
    },
    /// 3010 — UTXO already spent (race vs another tx, or replay).
    AlreadySpent { txid: String, index: u32 },
    /// 3020 — Ledger ID does not exist in the registry.
    UnknownLedger(String),
    /// 3030 — Contract exists but is currently disabled (kill switch).
    ContractDisabled(String),
    /// 3040 — Resource (NFT, block, tx, token, contract) not found.
    NotFound { kind: &'static str, id: String },
    /// 3050 — Resource (token registry, contract id, ledger id, etc.)
    /// already exists.
    AlreadyExists { kind: &'static str, id: String },
    /// 3060 — Address is frozen by compliance (freeze / seize order).
    AddressFrozen(String),
    /// 3070 — Operation conflict with concurrent state change.
    Conflict(String),
    /// 3071 — Governance action rejected by the protocol (timelock not elapsed,
    /// proposal not pending, unknown proposal, etc.). Unlike [`Conflict`], the
    /// reason is surfaced verbatim to the caller: governance enact/cancel is an
    /// authenticated operator-only surface and the rejection reasons carry no
    /// financial secrets (only timestamps + status names), so an operator must
    /// be able to see WHY their action was refused.
    GovernanceRejected { reason: String },
    /// 3072 — Surface refusée parce que le **mode restreint** est actif
    /// (protocole 2.10, `RuntimeConfig::restricted_mode`).
    ///
    /// Le message public est **explicite et non-sensible** : contrairement aux
    /// autres 3xxx, il ne s'agit pas d'un état financier à ne pas divulguer mais
    /// d'une propriété **publique et permanente** du réseau — n'importe qui peut
    /// la lire dans `GET /v1/config` et la voir changer dans l'historique de
    /// gouvernance. Vaguer le message ne protégerait rien et rendrait le refus
    /// indébuggable pour un intégrateur.
    ///
    /// `surface` nomme la famille refusée (`"custodial"`, `"bridge"`) — pas
    /// l'endpoint exact, pour que le message reste stable si une route bouge.
    RestrictedMode { surface: &'static str },
    /// 3073 — Fonctionnalité interdite par le **profil de lancement**
    /// `closed_loop` (0.35.0, `pms_config::Feature::forbidden_by_closed_loop`).
    ///
    /// Message public explicite, pour la même raison que 3072 : le profil et
    /// les interrupteurs sont une propriété publique du réseau (`GET
    /// /v1/config`). `feature` est le nom stable de l'interrupteur
    /// (`"fiat_onramp"`, `"market_pools"`…).
    FeatureForbidden { feature: &'static str },
    /// 3074 — Fonctionnalité éteinte par la gouvernance sur un réseau en profil
    /// `open` (interrupteur à `false`). Public et explicite, comme 3073.
    FeatureDisabled { feature: &'static str },
    /// 3075 — Faucet indisponible : jamais en mode réseau `mainnet`, jamais sous
    /// le profil `closed_loop` (0.35.0 A3). `reason` est une constante
    /// (`"network mode"` / `"closed_loop"`).
    FaucetUnavailable { reason: &'static str },
    /// 3076 — Transfert de bridge à moitié fait (0.35.0 A8) : le `BridgeLock`
    /// est persisté sur la source, son `BridgeMint` a été refusé. Les fonds
    /// sont verrouillés, pas perdus : `POST /admin/bridge/retry` avec
    /// `lock_block_id` livre le mint. Route opérateur : l'id du lock (un id de
    /// bloc, déjà au registre) est dans le message public ; la raison du refus
    /// reste interne.
    BridgeMintPending {
        lock_block_id: String,
        reason: String,
    },
    /// 3077 — Lot de gains de jeu refusé au consensus pour une raison autre que
    /// le budget (5041), le plafond d'un joueur (5042), le rejeu (3050), la clé
    /// (1050), la signature (4001) ou l'interrupteur (3074) : forme d'un
    /// paiement, plafond par paiement ou par lot, jour du DAG, politique
    /// absente, gel (0.36.0 B1). Public vague ; `reason` porte la cause.
    GameSettleRejected { reason: String },
    /// L'acte privilégié attend les approbations de l'autorité froide du
    /// ledger (0.37.0 B4e) : `request_id` désigne la demande gardée par le
    /// serveur (`GET /admin/authority/requests/{id}`). Route admin uniquement ;
    /// l'id n'est pas sensible, il est donc dans le message public.
    AuthorityApprovalRequired { request_id: String, reason: String },
    /// Refus de l'autorité froide au consensus (quorum, approbateur inconnu,
    /// signature, rejeu, antidatage). Route admin : raison remontée telle quelle.
    AuthorityRejected { reason: String },
    /// 3080 — An input is already spent, unknown, or appears twice in the
    /// transaction (0.38.0 B7b). Clients drop their local copy of the input
    /// (state divergence) and re-sync.
    DoubleSpend { reason: String },
    /// 3081 — An input is time-locked past now (0.38.0 B7b).
    InputTimeLocked { reason: String },
    /// 3082 — An output goes to an address that is not a registered acceptor
    /// (restricted mode or an `AcceptorsOnly` asset, 0.38.0 B7b).
    RecipientNotAcceptor { reason: String },
    /// 3083 — The fee the transaction burns is below the protocol minimum
    /// (0.38.0 B7b). Amounts stay internal; `GET /v1/estimate-fee` quotes it.
    InsufficientFee {
        provided: String,
        expected: String,
        taxable: String,
    },
    /// 3084 — The transaction is refused by another rule (0.38.0 B7b). Vague
    /// public message, the consensus reason is logged.
    TransactionRejected { reason: String },
    /// 3085 — Une politique de récompense aux détenteurs sort du couloir du
    /// ledger, ou le ledger n'a pas de couloir (0.40.0 B3). Le couloir est
    /// public (`GET /v1/config`) ; la raison (bornes, supply) reste interne.
    HolderRewardPolicyOutsideCorridor { reason: String },
    /// 3086 — Politique de récompense refusée au consensus pour une autre
    /// raison que l'interrupteur (3073/3074), le couloir (3085), la signature
    /// (4001) ou la clé (1050) : forme, rien à changer, pas de jour du DAG,
    /// actif inconnu (0.40.0 B3). Public vague ; `reason` porte la cause.
    HolderRewardPolicyRejected { reason: String },

    // ── 4xxx crypto / security (vague public, anti-enumeration) ───
    /// 4001 — Signature verification failed. Internal logs which
    /// input / pubkey / curve. Public message is generic so attackers
    /// can't probe for valid pubkeys.
    SignatureMismatch { reason: String },
    /// 4002 — Replay detected (block id already persisted, nonce
    /// reuse, etc.).
    ReplayDetected { reason: String },
    /// 4010 — Encryption / decryption error (X25519 / AES-256-GCM
    /// envelope corruption, missing recipient key, etc.).
    CryptoFailure { reason: String },
    /// 4020 — Authorization signature on a privileged payload
    /// (e.g. coordinator-only mint, treasury wallet bind) didn't
    /// match the configured master key.
    AuthorizationSignatureInvalid { reason: String },

    // ── 5xxx resource / quota (vague public) ──────────────────────
    /// 5001 — Per-IP rate limit hit.
    RateLimited,
    /// 5010 — Per-ledger gas pool empty (subscription / non-main
    /// ledger). Public says "Operation unavailable", logs say which
    /// ledger.
    /// Réserve de sponsorisation épuisée (protocole 2.9). L'émetteur du token
    /// doit la réapprovisionner ; la transaction est REFUSÉE, pas acceptée
    /// gratuitement — c'est précisément ce que 2.9 remplace.
    SponsorPoolEmpty { asset_id: String },
    /// Quota de sponsorisation atteint (par adresse, ou plafond journalier du
    /// pool). Distinct de l'épuisement : la réserve a du fonds, mais un
    /// garde-fou de l'émetteur s'applique.
    SponsorQuotaExceeded { asset_id: String },
    /// La transaction ne remplit pas les conditions d'éligibilité fixées par
    /// l'émetteur (montant sous le minimum sponsorisable, frais au-dessus de sa
    /// borne). L'utilisateur peut toujours payer lui-même.
    SponsorNotEligible { asset_id: String },
    /// 5020 — Ledger subscription expired or never bought.
    SubscriptionInactive(String),
    /// 5030 — The requested native-PMS mint exceeds the remaining
    /// emission budget for the current period (plan §3.1). Public
    /// message is the quota-style "budget exhausted" (no amounts —
    /// they'd leak the engine's emission state); `reason` carries the
    /// voie + amounts for logs.
    EmissionBudgetExhausted { reason: String },
    /// 5031 — Native-PMS mint is disabled by governance (`mint_enabled =
    /// false`, the emission kill-switch). Distinct from `5030` (budget
    /// exhausted, recovers next epoch): this is a deliberate, indefinite halt
    /// until governance re-enables minting. Operational state, not a secret —
    /// the public message says so plainly.
    MintDisabled,
    /// 5040 — A governed transfer limit refused the transfer at consensus
    /// (0.35.0 A6: per-transfer cap, daily transfer count, new-address
    /// cooldown). Public message stays vague — which limit tripped would
    /// reveal an address's activity or age; `reason` carries it for logs.
    TransferLimitExceeded { reason: String },
    /// 5041 — Le budget du jour d'une politique de jeu est épuisé (0.36.0 B1).
    /// Le lot attend le jour du DAG suivant. Public vague ; `reason` porte le
    /// montant demandé et le reste.
    GameBudgetExhausted { reason: String },
    /// 5042 — Un destinataire du lot a atteint son plafond du jour (0.36.0 B1).
    /// Public vague (lequel, et combien il a reçu, restent internes).
    GameWalletCapReached { reason: String },

    // ── 9xxx internal (vague public always) ───────────────────────
    /// 9001 — RocksDB / persist pipeline error.
    StorageError { reason: String },
    /// 9002 — DAG / consensus engine refused to integrate the block.
    ConsensusError { reason: String },
    /// 9999 — Catch-all for unexpected errors. Should be rare —
    /// tracking these in the metric tells us which handler still
    /// returns generic anyhow errors (migration target).
    Internal { reason: String },
}

impl ApiError {
    /// Stable numeric code — part of the public wire contract.
    pub fn code(&self) -> u32 {
        match self {
            ApiError::MissingAuth => 1001,
            ApiError::InvalidAuth => 1002,
            ApiError::AdminRequired => 1010,
            ApiError::ReadOnly { .. } => 1020,
            ApiError::IpNotAllowed { .. } => 1030,
            ApiError::InsufficientScope { .. } => 1040,
            ApiError::Forbidden { .. } => 1050,
            ApiError::OwnerProofRequired => 1060,
            ApiError::MalformedJson(_) => 2001,
            ApiError::InvalidAddress { .. } => 2010,
            ApiError::InvalidAmount { .. } => 2020,
            ApiError::InvalidField { .. } => 2030,
            ApiError::TooLarge { .. } => 2040,
            ApiError::InsufficientBalance { .. } => 3001,
            ApiError::AlreadySpent { .. } => 3010,
            ApiError::UnknownLedger(_) => 3020,
            ApiError::ContractDisabled(_) => 3030,
            ApiError::NotFound { .. } => 3040,
            ApiError::AlreadyExists { .. } => 3050,
            ApiError::AddressFrozen(_) => 3060,
            ApiError::Conflict(_) => 3070,
            ApiError::GovernanceRejected { .. } => 3071,
            ApiError::RestrictedMode { .. } => 3072,
            ApiError::FeatureForbidden { .. } => 3073,
            ApiError::FeatureDisabled { .. } => 3074,
            ApiError::FaucetUnavailable { .. } => 3075,
            ApiError::BridgeMintPending { .. } => 3076,
            ApiError::GameSettleRejected { .. } => 3077,
            ApiError::AuthorityApprovalRequired { .. } => 3078,
            ApiError::AuthorityRejected { .. } => 3079,
            ApiError::UnbalancedTransaction { .. } => 2050,
            ApiError::TransactionTooLarge { .. } => 2041,
            ApiError::DoubleSpend { .. } => 3080,
            ApiError::InputTimeLocked { .. } => 3081,
            ApiError::RecipientNotAcceptor { .. } => 3082,
            ApiError::InsufficientFee { .. } => 3083,
            ApiError::TransactionRejected { .. } => 3084,
            ApiError::HolderRewardPolicyOutsideCorridor { .. } => 3085,
            ApiError::HolderRewardPolicyRejected { .. } => 3086,
            ApiError::SignatureMismatch { .. } => 4001,
            ApiError::ReplayDetected { .. } => 4002,
            ApiError::CryptoFailure { .. } => 4010,
            ApiError::AuthorizationSignatureInvalid { .. } => 4020,
            ApiError::RateLimited => 5001,
            ApiError::SponsorPoolEmpty { .. } => 5011,
            ApiError::SponsorQuotaExceeded { .. } => 5012,
            ApiError::SponsorNotEligible { .. } => 5013,
            ApiError::SubscriptionInactive(_) => 5020,
            ApiError::EmissionBudgetExhausted { .. } => 5030,
            ApiError::MintDisabled => 5031,
            ApiError::TransferLimitExceeded { .. } => 5040,
            ApiError::GameBudgetExhausted { .. } => 5041,
            ApiError::GameWalletCapReached { .. } => 5042,
            ApiError::StorageError { .. } => 9001,
            ApiError::ConsensusError { .. } => 9002,
            ApiError::Internal { .. } => 9999,
        }
    }

    /// HTTP status code paired with this error.
    pub fn http_status(&self) -> StatusCode {
        match self {
            ApiError::MissingAuth | ApiError::InvalidAuth | ApiError::OwnerProofRequired => {
                StatusCode::UNAUTHORIZED
            }
            ApiError::AdminRequired
            | ApiError::IpNotAllowed { .. }
            | ApiError::InsufficientScope { .. }
            | ApiError::Forbidden { .. } => StatusCode::FORBIDDEN,
            ApiError::ReadOnly { .. }
            | ApiError::SponsorPoolEmpty { .. }
            | ApiError::SubscriptionInactive(_)
            | ApiError::EmissionBudgetExhausted { .. }
            | ApiError::MintDisabled => StatusCode::SERVICE_UNAVAILABLE,
            ApiError::MalformedJson(_)
            | ApiError::InvalidAddress { .. }
            | ApiError::InvalidAmount { .. }
            | ApiError::InvalidField { .. }
            | ApiError::CryptoFailure { .. } => StatusCode::BAD_REQUEST,
            ApiError::TooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            ApiError::InsufficientBalance { .. }
            | ApiError::AlreadySpent { .. }
            | ApiError::ContractDisabled(_)
            | ApiError::SponsorNotEligible { .. }
            | ApiError::AddressFrozen(_) => StatusCode::UNPROCESSABLE_ENTITY,
            ApiError::UnknownLedger(_) | ApiError::NotFound { .. } => StatusCode::NOT_FOUND,
            ApiError::AlreadyExists { .. }
            | ApiError::Conflict(_)
            | ApiError::GovernanceRejected { .. } => StatusCode::CONFLICT,
            // 403 et pas 404 : l'endpoint EXISTE, il est refusé par une politique
            // du réseau. Un 404 laisserait un intégrateur croire à une faute de
            // route et chercher au mauvais endroit.
            ApiError::RestrictedMode { .. }
            | ApiError::FeatureForbidden { .. }
            | ApiError::FeatureDisabled { .. }
            | ApiError::FaucetUnavailable { .. } => StatusCode::FORBIDDEN,
            // Crypto failures map to 401 instead of 400 to make timing
            // attacks against signature verification harder — same
            // status as a missing auth header so an attacker can't tell
            // "I passed the format check, just my sig was wrong" apart.
            ApiError::SignatureMismatch { .. }
            | ApiError::ReplayDetected { .. }
            | ApiError::AuthorizationSignatureInvalid { .. } => StatusCode::UNAUTHORIZED,
            ApiError::RateLimited
            | ApiError::SponsorQuotaExceeded { .. }
            | ApiError::TransferLimitExceeded { .. }
            | ApiError::GameBudgetExhausted { .. }
            | ApiError::GameWalletCapReached { .. } => StatusCode::TOO_MANY_REQUESTS,
            ApiError::GameSettleRejected { .. }
            | ApiError::HolderRewardPolicyOutsideCorridor { .. }
            | ApiError::HolderRewardPolicyRejected { .. } => StatusCode::UNPROCESSABLE_ENTITY,
            // L'acte attend une action humaine (approbations), pas une erreur client.
            ApiError::AuthorityApprovalRequired { .. } => StatusCode::CONFLICT,
            ApiError::AuthorityRejected { .. } => StatusCode::UNPROCESSABLE_ENTITY,
            ApiError::UnbalancedTransaction { .. } | ApiError::InsufficientFee { .. } => {
                StatusCode::BAD_REQUEST
            }
            ApiError::DoubleSpend { .. } => StatusCode::CONFLICT,
            ApiError::TransactionTooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            ApiError::InputTimeLocked { .. }
            | ApiError::RecipientNotAcceptor { .. }
            | ApiError::TransactionRejected { .. } => StatusCode::UNPROCESSABLE_ENTITY,
            // Réessayable : le lock est fait, seul le mint reste à livrer.
            ApiError::BridgeMintPending { .. } => StatusCode::SERVICE_UNAVAILABLE,
            ApiError::StorageError { .. }
            | ApiError::ConsensusError { .. }
            | ApiError::Internal { .. } => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// Public-facing message. **Vague** for state/auth/crypto/internal
    /// errors so attackers can't enumerate engine state through error
    /// strings; specific for validation errors where being explicit is
    /// useful and not a security risk.
    pub fn public_message(&self) -> String {
        match self {
            // Auth — vague (don't tell the attacker WHICH check failed).
            ApiError::MissingAuth => "Authentication required".into(),
            ApiError::InvalidAuth => "Authentication failed".into(),
            ApiError::AdminRequired => "Insufficient privileges".into(),
            ApiError::IpNotAllowed { .. } => "Insufficient privileges".into(),
            ApiError::Forbidden { .. } => "Operation forbidden".into(),
            ApiError::OwnerProofRequired => {
                "This read needs the owner's signature (X-PMS-Owner-Pubkey, X-PMS-Owner-Ts, X-PMS-Owner-Sig) or an operator key".into()
            }
            ApiError::InsufficientScope { required, .. } => {
                // Scope is OK to expose — the SDK needs to know which
                // scope to request, and listing required vs granted is
                // standard practice (Stripe does this).
                format!("Insufficient permissions (required: {})", required)
            }
            ApiError::ReadOnly { reason } => {
                format!("Service temporarily unavailable ({}): retry in 30s", reason)
            }

            // Validation — specific (helps legit clients, no info leak).
            ApiError::MalformedJson(reason) => format!("Malformed JSON: {}", reason),
            ApiError::InvalidAddress { .. } => "Invalid address format".into(),
            ApiError::InvalidAmount { reason } => format!("Invalid amount: {}", reason),
            ApiError::InvalidField { field, reason } => {
                format!("Invalid field '{}': {}", field, reason)
            }
            ApiError::TooLarge { kind, limit } => {
                format!("{} exceeds limit of {} bytes", kind, limit)
            }

            // State / business — vague.
            ApiError::InsufficientBalance { .. } => "Operation failed".into(),
            ApiError::AlreadySpent { .. } => "Operation failed".into(),
            ApiError::UnknownLedger(_) => "Resource not found".into(),
            ApiError::ContractDisabled(_) => "Operation unavailable".into(),
            ApiError::NotFound { kind, .. } => format!("{} not found", kind),
            ApiError::AlreadyExists { kind, .. } => format!("{} already exists", kind),
            ApiError::AddressFrozen(_) => "Operation forbidden".into(),
            ApiError::Conflict(_) => "Operation conflict".into(),
            // Operator-facing, non-sensitive reason — surfaced verbatim (cf. variant doc).
            ApiError::GovernanceRejected { reason } => reason.clone(),
            // Propriété PUBLIQUE du réseau (lisible dans /v1/config et dans
            // l'historique de gouvernance) : vaguer ne protégerait rien et
            // rendrait le refus indébuggable. Message actionnable, cf. doc variant.
            ApiError::RestrictedMode { surface } => {
                let base = format!(
                    "{surface} surface is disabled: the network runs in restricted mode (closed loop)"
                );
                match *surface {
                    // Seule la surface custodiale a un remplaçant à indiquer. Le
                    // bridge n'en a pas : sortir de la boucle est précisément ce
                    // que le mode interdit, pointer vers un contournement serait
                    // faux.
                    "custodial" => format!(
                        "{base}. Use the non-custodial path: POST /v1/tx/prepare then POST /wallet/tx/send."
                    ),
                    _ => format!("{base}."),
                }
            }
            // Propriété publique du réseau, comme 3072 (cf. doc variant).
            ApiError::FeatureForbidden { feature } => format!(
                "the {feature} feature is forbidden by the network's closed_loop launch profile"
            ),
            ApiError::FeatureDisabled { feature } => {
                format!("the {feature} feature is turned off on this network")
            }
            ApiError::FaucetUnavailable { .. } => {
                "the faucet is not available on mainnet or under closed_loop".into()
            }
            ApiError::GameSettleRejected { .. } => "Game settlement refused".into(),
            ApiError::HolderRewardPolicyOutsideCorridor { .. } => {
                "holder reward policy outside the ledger's governed corridor".into()
            }
            ApiError::HolderRewardPolicyRejected { .. } => "holder reward policy refused".into(),
            ApiError::AuthorityApprovalRequired { request_id, .. } => format!(
                "cold authority approval required: request {request_id} \
                 (GET /admin/authority/requests/{request_id})"
            ),
            ApiError::AuthorityRejected { reason } => reason.clone(),
            ApiError::UnbalancedTransaction { .. } => "the amounts do not add up".into(),
            ApiError::TransactionTooLarge { .. } => {
                "transaction exceeds the protocol size limits (inputs, outputs, bytes)".into()
            }
            ApiError::DoubleSpend { .. } => "this input cannot be used".into(),
            ApiError::InputTimeLocked { .. } => "locked funds cannot move yet".into(),
            ApiError::RecipientNotAcceptor { .. } => {
                "payment destination refused by the closed loop".into()
            }
            ApiError::InsufficientFee { .. } => {
                "fee below the protocol minimum (GET /v1/estimate-fee)".into()
            }
            ApiError::TransactionRejected { .. } => "transaction rejected".into(),
            ApiError::BridgeMintPending { lock_block_id, .. } => format!(
                "bridge lock {lock_block_id} is recorded but its mint is pending; \
                 retry with POST /admin/bridge/retry"
            ),

            // Crypto / security — always vague.
            ApiError::SignatureMismatch { .. } => "Authentication failed".into(),
            ApiError::ReplayDetected { .. } => "Authentication failed".into(),
            ApiError::CryptoFailure { .. } => "Invalid request".into(),
            ApiError::AuthorizationSignatureInvalid { .. } => "Authentication failed".into(),

            // Resource / quota.
            ApiError::RateLimited => "Rate limit exceeded".into(),
            // Messages publics VAGUES : révéler « le pool de tel token est vide »
            // ou « tu es sous le minimum sponsorisable » permettrait de sonder la
            // politique et la trésorerie d'un émetteur sans jamais transiger.
            ApiError::SponsorPoolEmpty { .. } => "Service temporarily unavailable".into(),
            ApiError::SponsorQuotaExceeded { .. } => "Rate limit exceeded".into(),
            ApiError::SponsorNotEligible { .. } => "Operation failed".into(),
            ApiError::SubscriptionInactive(_) => "Subscription required".into(),
            ApiError::EmissionBudgetExhausted { .. } => {
                "Emission budget exhausted for this period".into()
            }
            ApiError::MintDisabled => "Native mint is disabled".into(),
            ApiError::TransferLimitExceeded { .. } => "Transfer limit reached".into(),
            ApiError::GameBudgetExhausted { .. } => "Game payouts are paused until tomorrow".into(),
            ApiError::GameWalletCapReached { .. } => "Game payout limit hit for a recipient".into(),

            // Internal — never expose stack traces, RocksDB errors,
            // panics, etc. Operators see these in logs.
            ApiError::StorageError { .. } => "Internal error".into(),
            ApiError::ConsensusError { .. } => "Internal error".into(),
            ApiError::Internal { .. } => "Internal error".into(),
        }
    }

    /// Internal context for `tracing::warn!` / `tracing::error!`. Carries
    /// every field the variant has so the operator can debug from logs
    /// alone. Never sent to the client.
    pub fn internal_detail(&self) -> String {
        match self {
            ApiError::MissingAuth => "no Authorization / X-Admin-Token / X-API-Key header".into(),
            ApiError::InvalidAuth => "token comparison failed".into(),
            ApiError::AdminRequired => "user-scope token presented to admin route".into(),
            ApiError::IpNotAllowed { ip } => format!("IP not in admin allowlist: {}", ip),
            ApiError::InsufficientScope { required, granted } => format!(
                "insufficient scope: required={} granted={:?}",
                required, granted
            ),
            ApiError::Forbidden { reason } => reason.clone(),
            ApiError::OwnerProofRequired => {
                "closed_loop: per-address read without owner proof or ledger_read scope".into()
            }
            ApiError::ReadOnly { reason } => format!("read-only mode armed (reason: {})", reason),
            ApiError::MalformedJson(reason) => reason.clone(),
            ApiError::InvalidAddress { addr } => format!("address={}", addr),
            ApiError::InvalidAmount { reason } => reason.clone(),
            ApiError::InvalidField { field, reason } => {
                format!("field={} reason={}", field, reason)
            }
            ApiError::TooLarge { kind, limit } => format!("{} > {} bytes", kind, limit),
            ApiError::InsufficientBalance {
                addr,
                asset_id,
                requested,
                available,
            } => format!(
                "insufficient balance: addr={} asset={:?} requested={} available={}",
                addr, asset_id, requested, available
            ),
            ApiError::AlreadySpent { txid, index } => {
                format!("output already spent: {}#{}", txid, index)
            }
            ApiError::UnknownLedger(id) => format!("unknown ledger: {}", id),
            ApiError::ContractDisabled(id) => format!("contract disabled: {}", id),
            ApiError::NotFound { kind, id } => format!("{} not found: {}", kind, id),
            ApiError::AlreadyExists { kind, id } => format!("{} already exists: {}", kind, id),
            ApiError::AddressFrozen(addr) => format!("address frozen: {}", addr),
            ApiError::Conflict(reason) => reason.clone(),
            ApiError::GovernanceRejected { reason } => reason.clone(),
            ApiError::RestrictedMode { surface } => {
                format!("{surface} surface refused: restricted_mode=true")
            }
            ApiError::FeatureForbidden { feature } => {
                format!("feature {feature} refused: launch_profile=closed_loop")
            }
            ApiError::FeatureDisabled { feature } => format!("feature {feature} refused: off"),
            ApiError::FaucetUnavailable { reason } => format!("faucet refused: {reason}"),
            ApiError::BridgeMintPending {
                lock_block_id,
                reason,
            } => format!("bridge mint for lock {lock_block_id} failed: {reason}"),
            ApiError::GameSettleRejected { reason } => reason.clone(),
            ApiError::HolderRewardPolicyOutsideCorridor { reason }
            | ApiError::HolderRewardPolicyRejected { reason } => reason.clone(),
            ApiError::AuthorityApprovalRequired { reason, .. } => reason.clone(),
            ApiError::AuthorityRejected { reason } => reason.clone(),
            ApiError::UnbalancedTransaction { reason }
            | ApiError::TransactionTooLarge { reason }
            | ApiError::DoubleSpend { reason }
            | ApiError::InputTimeLocked { reason }
            | ApiError::RecipientNotAcceptor { reason }
            | ApiError::TransactionRejected { reason } => reason.clone(),
            ApiError::InsufficientFee {
                provided,
                expected,
                taxable,
            } => format!(
                "insufficient fee: burned {provided}, expected {expected} on taxable {taxable}"
            ),
            ApiError::SignatureMismatch { reason } => reason.clone(),
            ApiError::ReplayDetected { reason } => reason.clone(),
            ApiError::CryptoFailure { reason } => reason.clone(),
            ApiError::AuthorizationSignatureInvalid { reason } => reason.clone(),
            ApiError::RateLimited => "rate limit exceeded".into(),
            ApiError::SponsorPoolEmpty { asset_id } => {
                format!("sponsor pool exhausted for asset: {asset_id}")
            }
            ApiError::SponsorQuotaExceeded { asset_id } => {
                format!("sponsor quota exceeded for asset: {asset_id}")
            }
            ApiError::SponsorNotEligible { asset_id } => {
                format!("transaction not eligible for sponsorship: {asset_id}")
            }
            ApiError::SubscriptionInactive(id) => format!("subscription inactive: {}", id),
            // `reason` carries voie + amounts; no descriptive prefix so it
            // shares no word with the vague public message (leak test).
            ApiError::EmissionBudgetExhausted { reason } => reason.clone(),
            ApiError::MintDisabled => {
                "native PMS mint disabled by governance (mint_enabled=false)".into()
            }
            ApiError::TransferLimitExceeded { reason } => reason.clone(),
            ApiError::GameBudgetExhausted { reason } => reason.clone(),
            ApiError::GameWalletCapReached { reason } => reason.clone(),
            ApiError::StorageError { reason } => reason.clone(),
            ApiError::ConsensusError { reason } => reason.clone(),
            ApiError::Internal { reason } => reason.clone(),
        }
    }

    /// Extra fields appended to the public JSON body for SDK
    /// ergonomics — e.g. `reason: "manual"` on `ReadOnly` so SDK
    /// clients can distinguish memory pressure from operator
    /// maintenance without parsing the message string. Returns an
    /// empty object for variants that need no extras.
    fn public_extras(&self) -> Value {
        match self {
            // Read-only preserves the legacy fields so existing
            // clients (validated by the v0.7.23 sandbox test) keep
            // working through the migration to code-based handling.
            ApiError::ReadOnly { reason } => json!({
                "error": "read_only",
                "reason": reason,
                "retry_after_seconds": 30,
            }),
            ApiError::InsufficientScope { required, granted } => json!({
                "scope_required": required,
                "your_scopes": granted,
            }),
            // The id the operator fetches and the approvers sign (0.37.0 B4e).
            ApiError::AuthorityApprovalRequired { request_id, .. } => json!({
                "request_id": request_id,
            }),
            _ => json!({}),
        }
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", self.code(), self.internal_detail())
    }
}

impl std::error::Error for ApiError {}

impl ApiError {
    /// Maps a consensus rejection (`PutResult::Rejected(reason)`) to its
    /// stable code when the reason belongs to a known class — today the
    /// transfer limits (`5040`). `None` = keep the handler's generic mapping.
    pub fn from_consensus_rejection(reason: &str) -> Option<ApiError> {
        use pms_core::net_adapter as na;
        let r = reason.to_string();
        if reason.starts_with(pms_core::transfer_limits::TRANSFER_LIMIT_REJECTION) {
            return Some(ApiError::TransferLimitExceeded { reason: r });
        }
        if reason.starts_with(na::OUTPUT_ADDRESS_REJECTION) {
            return Some(ApiError::InvalidAddress { addr: r });
        }
        if reason.starts_with(na::AMOUNT_BOUND_REJECTION) {
            return Some(ApiError::InvalidAmount { reason: r });
        }
        if reason.starts_with(na::GAME_BUDGET_EXHAUSTED) {
            return Some(ApiError::GameBudgetExhausted { reason: r });
        }
        if reason.starts_with(na::GAME_WALLET_CAP_REACHED) {
            return Some(ApiError::GameWalletCapReached { reason: r });
        }
        if reason.starts_with(na::GAME_BATCH_REPLAY) {
            return Some(ApiError::AlreadyExists {
                kind: "game batch",
                id: r,
            });
        }
        if reason.starts_with(na::GAME_KEY_UNREGISTERED) {
            return Some(ApiError::Forbidden { reason: r });
        }
        if reason.starts_with(na::GAME_BAD_SIGNATURE) {
            return Some(ApiError::SignatureMismatch { reason: r });
        }
        if reason.starts_with(na::GAME_SWITCH_OFF) {
            return Some(ApiError::FeatureDisabled {
                feature: pms_config::Feature::GameSettlement.as_str(),
            });
        }
        if reason.starts_with(na::GAME_MINT_DISABLED) {
            return Some(ApiError::MintDisabled);
        }
        if reason.starts_with(na::GAME_SETTLE_REJECTION) {
            return Some(ApiError::GameSettleRejected { reason: r });
        }
        // Politique de récompense (0.40.0 B3) : interrupteur, couloir,
        // signature, clé, puis tout autre refus préfixé.
        if reason.starts_with(na::HOLDER_REWARD_FORBIDDEN) {
            return Some(ApiError::FeatureForbidden {
                feature: pms_config::Feature::HolderRewards.as_str(),
            });
        }
        if reason.starts_with(na::HOLDER_REWARD_SWITCH_OFF) {
            return Some(ApiError::FeatureDisabled {
                feature: pms_config::Feature::HolderRewards.as_str(),
            });
        }
        if reason.starts_with(na::HOLDER_REWARD_OUTSIDE_CORRIDOR) {
            return Some(ApiError::HolderRewardPolicyOutsideCorridor { reason: r });
        }
        if reason.starts_with(na::HOLDER_REWARD_BAD_SIGNATURE) {
            return Some(ApiError::SignatureMismatch { reason: r });
        }
        if reason.starts_with(na::HOLDER_REWARD_NOT_CREATOR) {
            return Some(ApiError::Forbidden { reason: r });
        }
        if reason.starts_with(na::HOLDER_REWARD_MINT_DISABLED) {
            return Some(ApiError::MintDisabled);
        }
        if reason.starts_with(na::HOLDER_REWARD_REJECTION) {
            return Some(ApiError::HolderRewardPolicyRejected { reason: r });
        }
        // An input lost to a concurrent spend, or no longer in the UTXO set
        // (0.38.0 B7b): state divergence for the client.
        if reason.starts_with(na::DOUBLE_SPEND_REJECTION)
            || reason.starts_with(na::INPUT_UNAVAILABLE_REJECTION)
        {
            return Some(ApiError::DoubleSpend { reason: r });
        }
        None
    }

    /// The API error of a `TxUtxo` refused by `validate_txutxo_full` (0.38.0
    /// B7b): one stable code per kind of rule, the consensus reason logged.
    pub fn from_tx_rejection(r: &pms_interface::TxRejection) -> ApiError {
        use pms_interface::TxRejectKind as K;
        let reason = r.detail.clone();
        match r.kind {
            K::DoubleSpend => ApiError::DoubleSpend { reason },
            K::TimeLocked => ApiError::InputTimeLocked { reason },
            K::Unauthorized => ApiError::SignatureMismatch { reason },
            K::Frozen => ApiError::AddressFrozen(reason),
            K::Unbalanced => ApiError::UnbalancedTransaction { reason },
            K::NotAcceptor => ApiError::RecipientNotAcceptor { reason },
            K::TooLarge => ApiError::TransactionTooLarge { reason },
            K::InvalidAddress => ApiError::InvalidAddress { addr: reason },
            K::Other => ApiError::TransactionRejected { reason },
        }
    }

    /// Status + JSON body, with the same metric and log as
    /// [`IntoResponse::into_response`] — for handlers whose arms all return a
    /// `(StatusCode, Json<Value>)` pair. Loses only the `Retry-After` header
    /// of `ReadOnly`, so do not use it for that variant.
    pub fn into_json_reply(self) -> (StatusCode, Json<Value>) {
        let (status, body) = self.reply_parts();
        (status, Json(body))
    }

    fn reply_parts(&self) -> (StatusCode, Value) {
        let code = self.code();
        let status = self.http_status();
        let public_message = self.public_message();
        let detail = self.internal_detail();

        // Emit a metric increment (labelled by the code as a string —
        // bounded cardinality of ~25 codes total, safe for Prometheus).
        crate::metrics::API_ERRORS
            .with_label_values(&[&code.to_string()])
            .inc();

        // Route to warn / error based on severity. Internal errors
        // and crypto failures are loud; auth/validation are common
        // and stay at warn level.
        if status.is_server_error() || matches!(code, 4001 | 4002 | 4010 | 4020) {
            tracing::error!(
                target: "api_error",
                code,
                status = %status,
                detail = %detail,
            );
        } else {
            tracing::warn!(
                target: "api_error",
                code,
                status = %status,
                detail = %detail,
            );
        }

        // Build the JSON body. Always includes `code` and `message`;
        // some variants merge extra fields for legacy compat or SDK
        // ergonomics (see `public_extras`).
        let mut body = json!({
            "code": code,
            "message": public_message,
        });
        if let (Some(map), Value::Object(extras)) = (body.as_object_mut(), self.public_extras()) {
            for (k, v) in extras {
                map.insert(k, v);
            }
        }

        (status, body)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, body) = self.reply_parts();
        let mut response = (status, Json(body)).into_response();

        // ReadOnly attaches a Retry-After header so well-behaved HTTP
        // clients back off without parsing the body.
        if matches!(self, ApiError::ReadOnly { .. }) {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
        }

        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_unique() {
        // All variants — kept in sync manually but enumerated here
        // so a mistake (two variants returning the same code) is
        // caught by `cargo test`. If you add a new variant to ApiError,
        // add it here too.
        let all = [
            ApiError::MissingAuth.code(),
            ApiError::InvalidAuth.code(),
            ApiError::AdminRequired.code(),
            ApiError::ReadOnly { reason: "x" }.code(),
            ApiError::IpNotAllowed { ip: "x".into() }.code(),
            ApiError::InsufficientScope {
                required: "x".into(),
                granted: vec![],
            }
            .code(),
            ApiError::Forbidden { reason: "x".into() }.code(),
            ApiError::OwnerProofRequired.code(),
            ApiError::MalformedJson("x".into()).code(),
            ApiError::InvalidAddress { addr: "x".into() }.code(),
            ApiError::InvalidAmount { reason: "x".into() }.code(),
            ApiError::InvalidField {
                field: "x",
                reason: "y".into(),
            }
            .code(),
            ApiError::TooLarge {
                kind: "x",
                limit: 1,
            }
            .code(),
            ApiError::InsufficientBalance {
                addr: "x".into(),
                asset_id: None,
                requested: "1".into(),
                available: "0".into(),
            }
            .code(),
            ApiError::AlreadySpent {
                txid: "x".into(),
                index: 0,
            }
            .code(),
            ApiError::UnknownLedger("x".into()).code(),
            ApiError::ContractDisabled("x".into()).code(),
            ApiError::NotFound {
                kind: "x",
                id: "y".into(),
            }
            .code(),
            ApiError::AlreadyExists {
                kind: "x",
                id: "y".into(),
            }
            .code(),
            ApiError::AddressFrozen("x".into()).code(),
            ApiError::Conflict("x".into()).code(),
            ApiError::GovernanceRejected { reason: "x".into() }.code(),
            ApiError::RestrictedMode {
                surface: "custodial",
            }
            .code(),
            ApiError::FeatureForbidden {
                feature: "fiat_onramp",
            }
            .code(),
            ApiError::FeatureDisabled {
                feature: "fiat_onramp",
            }
            .code(),
            ApiError::FaucetUnavailable {
                reason: "closed_loop",
            }
            .code(),
            ApiError::BridgeMintPending {
                lock_block_id: "x".into(),
                reason: "y".into(),
            }
            .code(),
            ApiError::GameSettleRejected { reason: "x".into() }.code(),
            ApiError::AuthorityApprovalRequired {
                request_id: "x".into(),
                reason: "y".into(),
            }
            .code(),
            ApiError::AuthorityRejected { reason: "x".into() }.code(),
            ApiError::UnbalancedTransaction { reason: "x".into() }.code(),
            ApiError::TransactionTooLarge { reason: "x".into() }.code(),
            ApiError::DoubleSpend { reason: "x".into() }.code(),
            ApiError::InputTimeLocked { reason: "x".into() }.code(),
            ApiError::RecipientNotAcceptor { reason: "x".into() }.code(),
            ApiError::InsufficientFee {
                provided: "x".into(),
                expected: "y".into(),
                taxable: "z".into(),
            }
            .code(),
            ApiError::TransactionRejected { reason: "x".into() }.code(),
            ApiError::HolderRewardPolicyOutsideCorridor { reason: "x".into() }.code(),
            ApiError::HolderRewardPolicyRejected { reason: "x".into() }.code(),
            ApiError::SignatureMismatch { reason: "x".into() }.code(),
            ApiError::ReplayDetected { reason: "x".into() }.code(),
            ApiError::CryptoFailure { reason: "x".into() }.code(),
            ApiError::AuthorizationSignatureInvalid { reason: "x".into() }.code(),
            ApiError::RateLimited.code(),
            ApiError::SponsorPoolEmpty {
                asset_id: "x".into(),
            }
            .code(),
            ApiError::SponsorQuotaExceeded {
                asset_id: "x".into(),
            }
            .code(),
            ApiError::SponsorNotEligible {
                asset_id: "x".into(),
            }
            .code(),
            ApiError::SubscriptionInactive("x".into()).code(),
            ApiError::EmissionBudgetExhausted { reason: "x".into() }.code(),
            ApiError::MintDisabled.code(),
            ApiError::TransferLimitExceeded { reason: "x".into() }.code(),
            ApiError::GameBudgetExhausted { reason: "x".into() }.code(),
            ApiError::GameWalletCapReached { reason: "x".into() }.code(),
            ApiError::StorageError { reason: "x".into() }.code(),
            ApiError::ConsensusError { reason: "x".into() }.code(),
            ApiError::Internal { reason: "x".into() }.code(),
        ];
        let mut seen = std::collections::HashSet::new();
        for c in all {
            assert!(seen.insert(c), "duplicate code: {}", c);
        }
    }

    /// Seule une LIMITE atteinte devient `5040` ; un état des limites illisible
    /// (panne) ou tout autre rejet garde le mapping générique du handler.
    #[test]
    fn only_transfer_limits_map_to_5040() {
        let limit = ApiError::from_consensus_rejection(
            "transfer limit: daily transfer count reached (3/3)",
        );
        let fault = ApiError::from_consensus_rejection(
            "transfer-limit state unavailable: counter: io error",
        );
        let race = ApiError::from_consensus_rejection("double-spend: outpoint x:0 already spent");
        let other =
            ApiError::from_consensus_rejection("utxo validation failed: asset balance mismatch");
        println!(
            "limit → {:?}\nfault → {fault:?}\nrace → {:?}\nother → {other:?}",
            limit.as_ref().map(ApiError::code),
            race.as_ref().map(ApiError::code)
        );
        assert_eq!(limit.map(|e| e.code()), Some(5040));
        assert!(fault.is_none(), "a storage fault is not a limit");
        // 0.38.0 B7b: a lost race on an input is a stable 3080.
        assert_eq!(race.map(|e| e.code()), Some(3080));
        assert!(other.is_none());
    }

    /// Chaque refus d'une politique de récompense (0.40.0 B3) a son code
    /// stable ; les raisons viennent des constantes du consensus, et le
    /// message public ne répète pas la raison interne.
    #[test]
    fn holder_reward_rejections_map_to_their_codes() {
        use pms_core::net_adapter as na;
        let cases = [
            (na::HOLDER_REWARD_FORBIDDEN.to_string(), 3073),
            (na::HOLDER_REWARD_SWITCH_OFF.to_string(), 3074),
            (format!("{} (no corridor governed)", na::HOLDER_REWARD_OUTSIDE_CORRIDOR), 3085),
            (na::HOLDER_REWARD_BAD_SIGNATURE.to_string(), 4001),
            (na::HOLDER_REWARD_NOT_CREATOR.to_string(), 1050),
            (na::HOLDER_REWARD_MINT_DISABLED.to_string(), 5031),
            ("holder rewards: no DAG day yet (ChainDay)".to_string(), 3086),
            ("holder rewards: nothing to change".to_string(), 3086),
        ];
        for (reason, want) in cases {
            let e = ApiError::from_consensus_rejection(&reason).expect("mapped");
            println!("{reason:70} → {} {:?}", e.code(), e.public_message());
            assert_eq!(e.code(), want, "{reason}");
        }
        let forbidden = ApiError::from_consensus_rejection(na::HOLDER_REWARD_FORBIDDEN).unwrap();
        assert!(forbidden.public_message().contains("holder_rewards"));
    }

    /// Chaque refus d'un lot de jeu a son code stable ; un refus inconnu du
    /// règlement reste `3077`, un rejet sans rapport n'est pas mappé.
    #[test]
    fn game_settle_rejections_map_to_their_codes() {
        let cases = [
            (
                "game settle: daily budget exhausted (requested=12.5, remaining=3.25)",
                Some(5041),
            ),
            ("game settle: per-wallet daily cap reached", Some(5042)),
            (
                "game settle: batch already settled (block ab12)",
                Some(3050),
            ),
            (
                "game settle: service key not registered for this asset",
                Some(1050),
            ),
            ("game settle: invalid service signature", Some(4001)),
            ("game settle: the game_settlement switch is off", Some(3074)),
            ("game settle: mint_enabled=false (kill-switch)", Some(5031)),
            (
                "game settle: payout 31 above the per-payout cap 30",
                Some(3077),
            ),
            // 0.38.0 B7b: a lost race on an input has its own code.
            ("double-spend: outpoint x:0 already spent", Some(3080)),
            ("utxo validation failed: asset balance mismatch", None),
        ];
        for (reason, want) in cases {
            let got = ApiError::from_consensus_rejection(reason).map(|e| e.code());
            println!("{reason:?} → {got:?}");
            assert_eq!(got, want, "{reason}");
        }
    }

    #[test]
    fn bridge_mint_pending_names_the_lock_not_the_reason() {
        let e = ApiError::BridgeMintPending {
            lock_block_id: "ab12cd".into(),
            reason: "rocksdb io error at /var/lib/pms secret-path".into(),
        };
        let public = e.public_message();
        println!("3076 public = {public:?} ; status = {}", e.http_status());
        assert_eq!(e.code(), 3076);
        assert_eq!(e.http_status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(
            public.contains("ab12cd"),
            "the operator needs the lock id to retry"
        );
        assert!(!public.contains("rocksdb") && !public.contains("secret-path"));
    }

    #[test]
    fn public_message_never_leaks_internal_detail() {
        // Variants that should be vague publicly — the internal
        // detail (address, amount, signature reason) MUST NOT appear
        // verbatim in the public message.
        let cases: Vec<ApiError> = vec![
            ApiError::InsufficientBalance {
                addr: "8e1secret_addr_xyz".into(),
                asset_id: Some("edenite".into()),
                requested: "999".into(),
                available: "1".into(),
            },
            ApiError::SignatureMismatch {
                reason: "ed25519 input[2] pubkey mismatch".into(),
            },
            ApiError::StorageError {
                reason: "rocksdb: l0 compaction stalled".into(),
            },
            ApiError::AddressFrozen("8e1frozen_addr".into()),
            // Emission budget: the amounts (requested/remaining/budget) MUST
            // stay internal — they'd reveal the engine's emission state.
            ApiError::EmissionBudgetExhausted {
                reason: "voie=onramp requested=0.99887766 remaining=0.05479452 budget=0.05479452"
                    .into(),
            },
            // Transfer limit: which limit tripped and the address's day of
            // first credit stay internal (activity / age of an address).
            ApiError::TransferLimitExceeded {
                reason: "transfer limit: new address cooldown (credited on day 20440, may send from day 20441)"
                    .into(),
            },
            // Game budget / wallet cap: amounts and remaining stay internal.
            ApiError::GameBudgetExhausted {
                reason: "game settle: daily budget exhausted (requested=12.5, remaining=3.25)".into(),
            },
            ApiError::GameWalletCapReached {
                reason: "game settle: per-wallet daily cap reached".into(),
            },
            ApiError::GameSettleRejected {
                reason: "game settle: recipient address is frozen: 8e1secretaddr".into(),
            },
            // Récompenses (0.40.0 B3) : bornes, supply et nom d'actif restent
            // internes (la partie sensible de la raison du consensus).
            ApiError::HolderRewardPolicyOutsideCorridor {
                reason: "(period_budget 5000.01 above maximum 5000, 50 bps of supply 1000000)".into(),
            },
            ApiError::HolderRewardPolicyRejected {
                reason: "asset not found: secret-asset-xyz".into(),
            },
            // Forbidden: the internal reason may name the current royalty
            // beneficiary address — it MUST NOT leak into the public message.
            ApiError::Forbidden {
                reason: "provided key is not the current royalty beneficiary 8e1benef_secret"
                    .into(),
            },
            // Transaction rejections (0.38.0 B7b): outpoints, addresses and
            // amounts of the consensus reason stay internal.
            ApiError::DoubleSpend {
                reason: "double-spend: outpoint 9f3c21aa77:1 already spent".into(),
            },
            ApiError::InputTimeLocked {
                reason: "input 0 is time-locked until 1797999999999 (now: 1797000000000)".into(),
            },
            ApiError::RecipientNotAcceptor {
                reason: "restricted mode: recipient is not a registered acceptor: 8e1notacceptor".into(),
            },
            ApiError::InsufficientFee {
                provided: "0.0000001".into(),
                expected: "3.0000001".into(),
                taxable: "100".into(),
            },
            ApiError::TransactionRejected {
                reason: "utxo validation failed: secretdetail42".into(),
            },
            ApiError::UnbalancedTransaction {
                reason: "asset balance mismatch: inputs=100 outputs=200".into(),
            },
        ];
        for err in cases {
            let public = err.public_message();
            let detail = err.internal_detail();
            // The public message must NOT contain any substring of the
            // internal detail that would be sensitive (the addresses,
            // amounts, RocksDB error reasons, etc.).
            for token in detail.split_whitespace() {
                if token.len() < 4 {
                    continue; // skip noise like "=" / "addr"
                }
                assert!(
                    !public.contains(token),
                    "public message '{}' leaks internal token '{}' from detail '{}'",
                    public,
                    token,
                    detail
                );
            }
        }
    }
}
