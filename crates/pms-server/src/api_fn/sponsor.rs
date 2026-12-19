//! Politique de sponsorisation du gaz par l'émetteur (protocole 2.9, phase 1).
//!
//! Un token custom peut déclarer QUI paie son gaz : l'utilisateur, ou un pool
//! approvisionné par l'émetteur. Ce module porte la **politique** (registre) ;
//! le pool et sa consommation arrivent en phase 2.
//!
//! - `POST /v1/sponsor/policy/prepare` — message canonique à signer
//! - `POST /v1/sponsor/policy` — applique le changement
//!
//! **Autorisé par la signature du `creator`**, jamais par le token admin : la
//! politique engage l'argent du pool, qui appartient à celui qui l'approvisionne.
//! Modèle repris de `RoyaltyUpdate` (protocole 2.7) — signature détachée
//! vérifiée au consensus, compteur `sponsor_version` monotone anti-rejeu.

use crate::api::AppState;
use crate::api_error::ApiError;
use crate::api_fn::market::{forge_persist_plain, resolve_meta};
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use pms_storage::{ConfigStorage, SponsorPoolStorage};
use pms_types::{GasSponsorMode, PlainPayload, SponsorLimits, TokenMetadata};
use pms_wallet::SignerBackend;
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::json;

/// Champs de sponsorisation acceptés **à la création** d'un asset.
///
/// Mutualisé par les quatre endpoints de création (token/SFT × admin/custodial)
/// via `#[serde(flatten)]` : un champ ajouté ici apparaît partout d'un coup,
/// sans qu'un des quatre puisse dériver silencieusement.
#[derive(Debug, Default, Deserialize)]
pub struct SponsorPolicyInput {
    /// Qui paie le gaz. Absent ⇒ [`GasSponsorMode::Disabled`].
    #[serde(default)]
    pub gas_sponsor_mode: Option<GasSponsorMode>,
    /// Prix déclaré d'une unité, en PMS. Absent ⇒ pas de composante proportionnelle.
    #[serde(default)]
    pub gas_rate: Option<String>,
    /// Garde-fous anti-vidange. Absent ⇒ aucune limite.
    #[serde(default)]
    pub sponsor_limits: Option<SponsorLimits>,
}

/// Valide format + **couloir gouverné** d'une politique de sponsorisation.
///
/// Le format (`validate_sponsor_fields`) est un invariant partagé avec le
/// registre et le consensus. Le couloir `[gas_rate_min, gas_rate_max]` vient de
/// la `RuntimeConfig` : c'est un paramètre de gouvernance, vérifié à l'ÉCRITURE
/// d'une politique et jamais à la lecture — resserrer le couloir n'invalide donc
/// pas rétroactivement les registres existants.
pub fn validate_sponsor_policy(
    state: &AppState,
    gas_rate: Option<&str>,
    sponsor_limits: Option<&SponsorLimits>,
) -> Result<(), ApiError> {
    let field = |e: String| ApiError::InvalidField {
        field: "sponsor",
        reason: e,
    };
    let rate = pms_types::validate_sponsor_fields(gas_rate, sponsor_limits).map_err(field)?;
    state
        .store
        .get_runtime_config()
        .unwrap_or_default()
        .check_gas_rate_corridor(rate)
        .map_err(field)
}

impl SponsorPolicyInput {
    /// Valide la politique fournie à la création d'un asset. Méthode plutôt que
    /// fonction à 3 arguments : les 4 endpoints de création n'ont plus à
    /// dépaqueter les mêmes champs dans le même ordre, et un cinquième ne peut
    /// pas se tromper d'argument.
    pub fn validate(&self, state: &AppState) -> Result<(), ApiError> {
        validate_sponsor_policy(
            state,
            self.gas_rate.as_deref(),
            self.sponsor_limits.as_ref(),
        )
    }
}

/// Crédite la **franchise d'amorçage** à la réserve d'un asset qui vient d'être
/// créé (protocole 2.9 §7).
///
/// # L'invariant qui empêche la machine à imprimer
///
/// La franchise doit rester **strictement inférieure** au `token_creation_fee`
/// effectif. Sinon créer des tokens en série devient rentable : chaque création
/// coûte N et rapporte ≥ N de capacité DAG gratuite. Le contrôle porte sur les
/// frais RÉSOLUS (`EffectiveFees` + `RuntimeConfig`), pas sur la config globale
/// — les deux valeurs sont surchargeables par ledger, et un opérateur pourrait
/// autrement ouvrir la faille sur un seul ledger.
///
/// **Fail-safe** : si l'invariant est violé, on n'octroie RIEN et on logge une
/// erreur, plutôt que de bloquer la création du token. Une config mal réglée ne
/// doit ni distribuer d'argent gratuit ni casser le service.
///
/// La franchise n'est jamais retirable ([`SponsorPool::withdrawable`]) : sans
/// ça, créer un token puis retirer la franchise serait un faucet.
pub fn grant_bootstrap_franchise(state: &AppState, asset_id: &str) {
    use pms_storage::SponsorPoolStorage;

    let rc = state.store.get_runtime_config().unwrap_or_default();
    let dec = |s: Option<&str>| {
        s.map(str::trim)
            .filter(|v| !v.is_empty())
            .and_then(|v| Decimal::from_str_exact(v).ok())
    };
    let franchise = dec(rc.gas_franchise_pms.as_deref()).unwrap_or(Decimal::ZERO);
    if franchise <= Decimal::ZERO {
        return; // désactivée : rien à faire, cas nominal.
    }

    let creation_fee = dec(rc.token_creation_fee.as_deref())
        .or_else(|| dec(state.effective_fees.token_creation_fee.as_deref()))
        .unwrap_or(Decimal::ZERO);
    let franchise = match effective_franchise(franchise, creation_fee) {
        Some(f) => f,
        None => {
            tracing::error!(
                "franchise d'amorçage NON octroyée pour {asset_id} : \
                 gas_franchise_pms ({franchise}) >= token_creation_fee ({creation_fee}). \
                 Créer des tokens en série deviendrait rentable — corriger la config."
            );
            return;
        }
    };

    match state
        .store
        .ensure_sponsor_pool(asset_id, franchise, pms_utils::ts_ms() as i64)
    {
        Ok(true) => {
            tracing::info!("⛽ Franchise d'amorçage : {asset_id} crédité de {franchise} PMS")
        }
        // Pool déjà existant : la franchise n'est offerte qu'UNE fois par asset.
        Ok(false) => {}
        Err(e) => tracing::warn!("franchise d'amorçage {asset_id}: {e}"),
    }
}

/// Décide si une franchise peut être octroyée, au vu du coût de création d'un
/// token. `None` = refus.
///
/// **L'invariant anti-farming** : `franchise < token_creation_fee`, strictement.
/// À égalité, créer un token est déjà gratuit en net ; au-dessus, c'est
/// rentable. Dans les deux cas, créer des tokens en série devient un moyen de
/// farmer de la capacité DAG aux frais du réseau.
///
/// Fonction pure, séparée de [`grant_bootstrap_franchise`] pour être testable
/// sans monter un `AppState` — c'est la règle qui protège la trésorerie
/// commune, elle mérite son propre test.
pub(crate) fn effective_franchise(franchise: Decimal, creation_fee: Decimal) -> Option<Decimal> {
    if franchise <= Decimal::ZERO || franchise >= creation_fee {
        None
    } else {
        Some(franchise)
    }
}

/// Deltas sur la politique courante (partagé par prepare + update).
///
/// Deltas et non valeurs absolues, comme `RoyaltyUpdate` : un champ omis est
/// CONSERVÉ. Avec des valeurs absolues, omettre `sponsor_limits` effacerait tous
/// les garde-fous — un oubli d'appelant ouvrirait le pool au spam. Effacer un
/// champ exige donc un `clear_*` explicite.
#[derive(Debug, Deserialize)]
pub struct SponsorPolicyChangeRequest {
    pub asset_id: String,
    #[serde(default)]
    pub gas_sponsor_mode: Option<GasSponsorMode>,
    #[serde(default)]
    pub gas_rate: Option<String>,
    #[serde(default)]
    pub sponsor_limits: Option<SponsorLimits>,
    /// Efface `gas_rate` (retour au plancher réseau seul).
    #[serde(default)]
    pub clear_gas_rate: bool,
    /// Efface TOUS les garde-fous. À n'utiliser qu'en connaissance de cause.
    #[serde(default)]
    pub clear_limits: bool,
}

/// Requête `POST /v1/sponsor/policy` : deltas + **autorisation** — soit la clé
/// privée custodiée du `creator` (le serveur signe), soit une signature
/// pré-calculée (le coordinateur ne voit jamais la clé).
#[derive(Debug, Deserialize)]
pub struct SponsorPolicyUpdateRequest {
    #[serde(flatten)]
    pub change: SponsorPolicyChangeRequest,
    /// Voie custodiale : clé privée base64 du `creator`.
    #[serde(default)]
    pub authorizer_private_key_b64: Option<String>,
    /// Voie pré-signée : pubkey sec1 hex du `creator`.
    #[serde(default)]
    pub auth_pubkey_hex: Option<String>,
    /// Voie pré-signée : signature base64 sur `sponsor_policy_update_signing_message`.
    #[serde(default)]
    pub auth_signature_b64: Option<String>,
}

/// Politique résolue (courante + deltas) et son message d'autorisation.
struct ResolvedChange {
    current: TokenMetadata,
    mode: Option<GasSponsorMode>,
    gas_rate: Option<String>,
    limits: Option<SponsorLimits>,
    /// Message canonique à signer, lié à `current.sponsor_version`.
    message_hex: String,
}

/// Résout la nouvelle politique absolue et le message d'autorisation
/// correspondant. **Partagé par `prepare` et `update`** : c'est ce qui rend
/// structurellement impossible que le message distribué par `prepare` diffère de
/// celui que `update` fait vérifier. Deux call sites jumeaux ne le garantissaient
/// que par coïncidence.
fn resolve_change(
    state: &AppState,
    req: &SponsorPolicyChangeRequest,
) -> Result<ResolvedChange, ApiError> {
    let current = crate::api_fn::market::resolve_meta_or_404(state, &req.asset_id)?;
    let mode = req.gas_sponsor_mode.or(current.gas_sponsor_mode);
    let gas_rate = if req.clear_gas_rate {
        None
    } else {
        req.gas_rate.clone().or_else(|| current.gas_rate.clone())
    };
    let limits = if req.clear_limits {
        None
    } else {
        req.sponsor_limits
            .clone()
            .or_else(|| current.sponsor_limits.clone())
    };
    validate_sponsor_policy(state, gas_rate.as_deref(), limits.as_ref())?;
    let message_hex = pms_types::sponsor_policy_update_signing_message(
        &state.settings.network.network_id,
        &req.asset_id,
        mode,
        gas_rate.as_deref(),
        limits.as_ref(),
        current.sponsor_version,
    );
    Ok(ResolvedChange {
        current,
        mode,
        gas_rate,
        limits,
        message_hex,
    })
}

/// `GET /v1/sponsor/policy/{asset_id}` — politique de sponsorisation courante.
/// Public : un utilisateur doit pouvoir savoir AVANT de transiger s'il devra
/// détenir du PMS, et un auditeur doit pouvoir lire les garde-fous d'un pool.
pub async fn get_sponsor_policy(
    State(state): State<AppState>,
    Path(asset_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let meta = resolve_meta(&state, &asset_id).ok_or_else(|| ApiError::NotFound {
        kind: "asset",
        id: asset_id.clone(),
    })?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "asset_id": asset_id,
            "creator": meta.creator,
            "gas_sponsor_mode": meta.effective_sponsor_mode(),
            "gas_rate": meta.gas_rate,
            "sponsor_limits": meta.sponsor_limits,
            "sponsor_version": meta.sponsor_version,
        })),
    ))
}

/// `POST /v1/sponsor/policy/prepare` — renvoie le message canonique à SIGNER par
/// la clé du `creator`, sans rien produire. Permet la voie non-custodiale.
pub async fn sponsor_policy_prepare(
    State(state): State<AppState>,
    Json(req): Json<SponsorPolicyChangeRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let c = resolve_change(&state, &req)?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "asset_id": req.asset_id,
            "creator": c.current.creator,
            "current_sponsor_version": c.current.sponsor_version,
            "new_gas_sponsor_mode": c.mode,
            "new_gas_rate": c.gas_rate,
            "new_sponsor_limits": c.limits,
            "message_hex": c.message_hex,
        })),
    ))
}

/// `POST /v1/sponsor/policy` — applique le changement, **autorisé par la
/// signature du `creator`** (custodiale ou pré-signée). Aucun token admin requis.
/// Le consensus RE-VÉRIFIE la signature (défense en profondeur).
pub async fn sponsor_policy_update(
    State(state): State<AppState>,
    Json(req): Json<SponsorPolicyUpdateRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let c = resolve_change(&state, &req.change)?;
    let (auth_pubkey_hex, auth_signature_b64) = crate::api_fn::market::resolve_authorization(
        req.authorizer_private_key_b64.as_deref(),
        req.auth_pubkey_hex.as_deref(),
        req.auth_signature_b64.as_deref(),
        &c.message_hex,
        &c.current.creator,
        "asset creator",
        state.is_restricted(),
    )?;

    let payload = PlainPayload::SponsorPolicyUpdate {
        asset_id: req.change.asset_id.clone(),
        gas_sponsor_mode: c.mode,
        gas_rate: c.gas_rate.clone(),
        sponsor_limits: c.limits.clone(),
        auth_pubkey_hex,
        auth_signature_b64,
    };
    let block_id = forge_persist_plain(&state, payload, "SponsorPolicyUpdate").await?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "status": "ok",
            "asset_id": req.change.asset_id,
            "gas_sponsor_mode": c.mode,
            "gas_rate": c.gas_rate,
            "sponsor_limits": c.limits,
            "block_id": block_id,
        })),
    ))
}

// ═══════════════════════════════════════════════════════════════════════════
// Réserve : dépôt et lecture (protocole 2.9 §5.1)
// ═══════════════════════════════════════════════════════════════════════════

/// Requête `POST /v1/sponsor/deposit`.
///
/// Voie custodiale : le serveur bâtit et signe la transaction avec la clé
/// fournie. **Aucune signature détachée n'est nécessaire** — les inputs sont
/// signés par leur propriétaire, donc personne ne peut déposer l'argent d'un
/// tiers, et abonder le pool d'autrui n'est pas une attaque (le donateur ne
/// peut pas reprendre son cadeau : seul le `creator` retire).
#[derive(Debug, Deserialize)]
pub struct SponsorDepositRequest {
    pub asset_id: String,
    /// Montant en PMS à verrouiller sur la réserve.
    pub amount: String,
    /// Clé privée base64 du déposant (custodiée).
    pub depositor_private_key_b64: String,
}

/// `GET /v1/sponsor/pool/{asset_id}` — état de la réserve. Public : l'invariant
/// « somme des UTXOs de l'adresse == déposé − réglé » doit être vérifiable par
/// n'importe qui, sans privilège.
pub async fn get_sponsor_pool(
    State(state): State<AppState>,
    Path(asset_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    // L'asset doit exister — sinon on renverrait un pool vide pour un `asset_id`
    // inventé, ce qui donnerait à croire qu'une réserve l'attend.
    crate::api_fn::market::resolve_meta_or_404(&state, &asset_id)?;
    let reserve = pms_types::sponsor_pool_address(&asset_id);
    let pool = state
        .store
        .get_sponsor_pool(&asset_id)
        .map_err(|e| ApiError::StorageError {
            reason: e.to_string(),
        })?;

    let body = match pool {
        Some(p) => json!({
            "asset_id": asset_id,
            "reserve_address": reserve,
            "deposited": p.deposited.to_string(),
            "franchise": p.franchise.to_string(),
            "consumed": p.consumed.to_string(),
            "settled": p.settled.to_string(),
            "available": p.available().to_string(),
            "window_spent": p.window_spent.to_string(),
            "window_start_ms": p.window_start_ms,
            "withdrawable": p.withdrawable().to_string(),
            "settleable": p.settleable().to_string(),
            "version": p.version,
        }),
        // Pas encore de pool : on renvoie quand même l'adresse de réserve, pour
        // qu'un émetteur puisse l'approvisionner avant tout premier dépôt.
        None => json!({
            "asset_id": asset_id,
            "reserve_address": reserve,
            "deposited": "0", "franchise": "0", "consumed": "0", "settled": "0",
            "available": "0", "withdrawable": "0", "settleable": "0", "version": 0,
            "window_spent": "0", "window_start_ms": 0,
        }),
    };
    Ok((StatusCode::OK, Json(body)))
}

/// `POST /v1/sponsor/deposit` — verrouille du PMS sur la réserve de l'asset.
///
/// Le montant crédité est RE-DÉRIVÉ au consensus depuis les outputs ; ce
/// handler ne fait que bâtir la transaction correspondante.
pub async fn sponsor_deposit(
    State(state): State<AppState>,
    Json(req): Json<SponsorDepositRequest>,
) -> Result<impl IntoResponse, ApiError> {
    use pms_types::{Transaction, TxInput, TxOutput};

    crate::api_fn::market::resolve_meta_or_404(&state, &req.asset_id)?;

    let amount = Decimal::from_str_exact(req.amount.trim())
        .ok()
        .filter(|d| *d > Decimal::ZERO)
        .ok_or_else(|| ApiError::InvalidAmount {
            reason: "amount must be a positive decimal".into(),
        })?;

    let wallet = crate::api_fn::wallet_factory::wallet_from_b64(&req.depositor_private_key_b64)
        .map_err(|e| ApiError::InvalidField {
            field: "depositor_private_key_b64",
            reason: e.to_string(),
        })?;
    let hrp = &state.settings.address.hrp;
    let depositor = wallet.get_address(hrp);
    // Formes-propriétaire équivalentes : du PMS minté vers la pubkey hex reste
    // dépensable pour un dépôt (fix « fonds piégés » v0.32.0).
    let forms =
        pms_wallet::spend_address_forms(hrp, &wallet.public_key_hex, &wallet.x25519_pub_hex);

    // Le dépôt est une transaction PMS native : elle paie son propre frais,
    // comme n'importe quelle autre. Cotation par la MÊME fonction que les
    // transferts, donc aucune divergence possible.
    let fee = crate::api_fn::tx_helpers::quote_transfer_fee(
        &state.store,
        &state.tps_tracker,
        None,
        amount,
    );

    let adapter = state.srv.adapter_arc();
    let (selected, selected_sum) =
        crate::api_fn::tx_helpers::select_utxos_multi(&adapter, &forms, amount + fee, &None)
            .await
            .map_err(|_| ApiError::InsufficientBalance {
                addr: depositor.clone(),
                asset_id: None,
                requested: (amount + fee).to_string(),
                available: "0".into(),
            })?;

    let reserve = pms_types::sponsor_pool_address(&req.asset_id);
    let inputs: Vec<TxInput> = selected
        .iter()
        .map(|(oid, _, _)| TxInput { out: oid.clone() })
        .collect();
    let mut outputs = vec![TxOutput::new(reserve.clone(), amount.to_string(), None)];
    // Change au déposant sous sa forme CANONIQUE — le consensus reconnaît le
    // change par identité d'adresse, donc les deux formes conviennent, mais on
    // émet la canonique par principe.
    let change = selected_sum - amount - fee;
    if change > Decimal::ZERO {
        outputs.push(TxOutput::new(depositor.clone(), change.to_string(), None));
    }

    let unsigned = Transaction {
        inputs,
        outputs,
        fee: fee.to_string(),
        unlocks: vec![],
    };
    let msg = unsigned
        .signing_message(&state.settings.network.network_id)
        .map_err(|e| ApiError::Internal {
            reason: format!("tx hash failed: {e}"),
        })?;
    let sig = wallet.sign(&msg).map_err(|e| ApiError::Internal {
        reason: format!("signing failed: {e:?}"),
    })?;
    let tx = Transaction {
        unlocks: crate::api_fn::tx_helpers::replicate_unlocks(
            &wallet.public_key_hex,
            &sig,
            unsigned.inputs.len(),
        ),
        ..unsigned
    };

    let block_id = forge_persist_plain(
        &state,
        PlainPayload::SponsorDeposit {
            asset_id: req.asset_id.clone(),
            tx,
        },
        "SponsorDeposit",
    )
    .await?;

    // Volontairement PAS d'état du pool dans cette réponse : la CF est écrite par
    // la tâche de persistance en arrière-plan, donc une relecture immédiate
    // renverrait la valeur d'AVANT le dépôt (ou `null` au premier). Renvoyer un
    // solde périmé serait pire que ne rien renvoyer — l'appelant lit
    // `GET /v1/sponsor/pool/{asset_id}` quand il veut l'état à jour.
    Ok((
        StatusCode::OK,
        Json(json!({
            "status": "ok",
            "asset_id": req.asset_id,
            "reserve_address": reserve,
            "deposited": amount.to_string(),
            "fee": fee.to_string(),
            "block_id": block_id,
        })),
    ))
}

#[cfg(test)]
mod tests {
    use super::effective_franchise;
    use rust_decimal::Decimal;

    fn dec(s: &str) -> Decimal {
        Decimal::from_str_exact(s).expect("décimal de test valide")
    }

    /// L'invariant qui empêche la franchise de devenir une machine à imprimer.
    #[test]
    fn franchise_must_stay_below_the_token_creation_fee() {
        let cases = [
            ("franchise saine", dec("0.5"), dec("100"), Some(dec("0.5"))),
            (
                "juste sous le coût",
                dec("99.99999999"),
                dec("100"),
                Some(dec("99.99999999")),
            ),
            ("ÉGALE au coût", dec("100"), dec("100"), None),
            ("au-dessus du coût", dec("150"), dec("100"), None),
            ("coût de création nul", dec("0.5"), dec("0"), None),
            ("franchise désactivée", dec("0"), dec("100"), None),
            ("franchise négative", dec("-1"), dec("100"), None),
        ];
        println!("--- octroi de la franchise (franchise vs coût de création) ---");
        for (label, franchise, fee, expected) in cases {
            let got = effective_franchise(franchise, fee);
            let verdict = match got {
                Some(v) => format!("octroyée {v}"),
                None => "REFUSÉE".to_string(),
            };
            println!("  {label:<24} franchise={franchise:<12} coût={fee:<5} → {verdict}");
            assert_eq!(got, expected, "cas « {label} »");
        }
    }

    /// À égalité, créer un token coûte N et rapporte N : le farming est déjà
    /// rentable en capacité DAG. C'est pour ça que la comparaison est stricte.
    #[test]
    fn equality_is_already_farmable_hence_rejected() {
        assert_eq!(effective_franchise(dec("100"), dec("100")), None);
        // Un centième de PMS d'écart suffit à rendre le farming perdant.
        assert_eq!(
            effective_franchise(dec("99.99"), dec("100")),
            Some(dec("99.99"))
        );
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Retrait de la réserve (protocole 2.9 §5.2)
// ═══════════════════════════════════════════════════════════════════════════

/// Requête `POST /v1/sponsor/withdraw[/prepare]`.
#[derive(Debug, Deserialize)]
pub struct SponsorWithdrawRequest {
    pub asset_id: String,
    /// Montant en PMS à retirer. Borné par `withdrawable` — jamais par le solde
    /// on-chain de la réserve, qui inclut ce que les utilisateurs ont déjà
    /// dépensé mais qui n'a pas encore été brûlé.
    pub amount: String,
    /// Destinataire. Absent ⇒ le `creator` lui-même.
    #[serde(default)]
    pub to: Option<String>,
    /// Voie custodiale : clé privée base64 du `creator`.
    #[serde(default)]
    pub authorizer_private_key_b64: Option<String>,
    /// Voie pré-signée.
    #[serde(default)]
    pub auth_pubkey_hex: Option<String>,
    #[serde(default)]
    pub auth_signature_b64: Option<String>,
}

/// Résout `(creator, destinataire, montant, message à signer)` d'un retrait.
/// Partagé par `prepare` et `withdraw` — le message distribué ne peut donc pas
/// diverger de celui qui sera vérifié.
async fn resolve_withdraw(
    state: &AppState,
    req: &SponsorWithdrawRequest,
) -> Result<(TokenMetadata, String, Decimal, String), ApiError> {
    let meta = crate::api_fn::market::resolve_meta_or_404(state, &req.asset_id)?;
    let amount = Decimal::from_str_exact(req.amount.trim())
        .ok()
        .filter(|d| *d > Decimal::ZERO)
        .ok_or_else(|| ApiError::InvalidAmount {
            reason: "amount must be a positive decimal".into(),
        })?;
    let pool = state
        .store
        .get_sponsor_pool(&req.asset_id)
        .map_err(|e| ApiError::StorageError {
            reason: e.to_string(),
        })?
        .ok_or_else(|| ApiError::NotFound {
            kind: "sponsor pool",
            id: req.asset_id.clone(),
        })?;
    if amount > pool.withdrawable() {
        // Message public vague : révéler le retirable exact laisserait sonder la
        // consommation d'un émetteur sans jamais transiger.
        return Err(ApiError::InsufficientBalance {
            addr: pms_types::sponsor_pool_address(&req.asset_id),
            asset_id: None,
            requested: amount.to_string(),
            available: pool.withdrawable().to_string(),
        });
    }
    let to = req.to.clone().unwrap_or_else(|| meta.creator.clone());
    let msg = pms_types::sponsor_withdraw_signing_message(
        &state.settings.network.network_id,
        &req.asset_id,
        &amount.to_string(),
        &to,
        pool.version,
    );
    Ok((meta, to, amount, msg))
}

/// `POST /v1/sponsor/withdraw/prepare` — message canonique à signer par le
/// `creator`, sans rien produire.
pub async fn sponsor_withdraw_prepare(
    State(state): State<AppState>,
    Json(req): Json<SponsorWithdrawRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let (meta, to, amount, msg) = resolve_withdraw(&state, &req).await?;
    let pool = state.store.get_sponsor_pool(&req.asset_id).ok().flatten();
    Ok((
        StatusCode::OK,
        Json(json!({
            "asset_id": req.asset_id,
            "creator": meta.creator,
            "to": to,
            "amount": amount.to_string(),
            "withdrawable": pool.as_ref().map(|p| p.withdrawable().to_string()),
            "current_version": pool.as_ref().map(|p| p.version),
            "message_hex": msg,
        })),
    ))
}

/// `POST /v1/sponsor/withdraw` — retire du PMS de la réserve, **autorisé par la
/// signature du `creator`**. Aucun token admin. Le consensus re-vérifie tout.
pub async fn sponsor_withdraw(
    State(state): State<AppState>,
    Json(req): Json<SponsorWithdrawRequest>,
) -> Result<impl IntoResponse, ApiError> {
    use pms_types::{TxInput, TxOutput};

    let (meta, to, amount, msg) = resolve_withdraw(&state, &req).await?;
    let (auth_pubkey_hex, auth_signature_b64) = crate::api_fn::market::resolve_authorization(
        req.authorizer_private_key_b64.as_deref(),
        req.auth_pubkey_hex.as_deref(),
        req.auth_signature_b64.as_deref(),
        &msg,
        &meta.creator,
        "asset creator",
        state.is_restricted(),
    )?;

    // Sélection largest-first des UTXOs de la réserve.
    let reserve = pms_types::sponsor_pool_address(&req.asset_id);
    let adapter = state.srv.adapter_arc();
    let mut utxos: Vec<_> = adapter
        .utxos_by_address(&reserve)
        .await
        .into_iter()
        .filter(|(_, o)| o.asset_id.is_none())
        .filter_map(|(id, o)| Decimal::from_str_exact(&o.amount).ok().map(|v| (id, v)))
        .collect();
    utxos.sort_by(|a, b| b.1.cmp(&a.1));

    let mut inputs = Vec::new();
    let mut selected = Decimal::ZERO;
    for (id, v) in utxos {
        inputs.push(TxInput { out: id });
        selected += v;
        if selected >= amount {
            break;
        }
    }
    if selected < amount {
        // La comptabilité autorise le retrait mais la réserve on-chain ne suit
        // pas : violation de l'invariant I1, pas un cas nominal.
        tracing::error!(
            "INVARIANT I1 VIOLÉ pour {} : réserve on-chain {selected} < retrait autorisé {amount}",
            req.asset_id
        );
        return Err(ApiError::Internal {
            reason: format!("reserve UTXOs ({selected}) below authorized withdrawal ({amount})"),
        });
    }

    let mut outputs = vec![TxOutput::new(to.clone(), amount.to_string(), None)];
    let change = selected - amount;
    if change > Decimal::ZERO {
        outputs.push(TxOutput::new(reserve.clone(), change.to_string(), None));
    }

    let block_id = forge_persist_plain(
        &state,
        PlainPayload::SponsorWithdraw {
            asset_id: req.asset_id.clone(),
            inputs,
            outputs,
            to: to.clone(),
            amount: amount.to_string(),
            auth_pubkey_hex,
            auth_signature_b64,
        },
        "SponsorWithdraw",
    )
    .await?;

    Ok((
        StatusCode::OK,
        Json(json!({
            "status": "ok",
            "asset_id": req.asset_id,
            "to": to,
            "amount": amount.to_string(),
            "block_id": block_id,
        })),
    ))
}

// ═══════════════════════════════════════════════════════════════════════════
// Allowlist de sponsorisation (protocole 2.9 P4b, §8)
// ═══════════════════════════════════════════════════════════════════════════

/// Corps de `POST /v1/sponsor/allowlist{,/prepare}`.
#[derive(Debug, Deserialize)]
pub struct SponsorAllowlistRequest {
    /// Asset ciblé.
    pub asset_id: String,
    /// Adresses à inscrire (bech32m, pubkey hex compressée ou non).
    #[serde(default)]
    pub add: Vec<String>,
    /// Adresses à retirer.
    #[serde(default)]
    pub remove: Vec<String>,
    /// Voie custodiale : clé privée base64 du `creator`.
    #[serde(default)]
    pub authorizer_private_key_b64: Option<String>,
    /// Voie pré-signée : pubkey sec1 hex du `creator`.
    #[serde(default)]
    pub auth_pubkey_hex: Option<String>,
    /// Voie pré-signée : signature base64 sur
    /// `sponsor_allowlist_update_signing_message`.
    #[serde(default)]
    pub auth_signature_b64: Option<String>,
}

/// Métadonnées + message canonique d'un changement d'allowlist.
struct ResolvedAllowlist {
    creator: String,
    sponsor_version: u64,
    message_hex: String,
}

/// Valide la requête et construit le message à signer.
///
/// Le rejet d'un update vide est fait ICI **et** au consensus : un bloc vide
/// consommerait une `sponsor_version` et invaliderait les autorisations en vol
/// pour zéro effet — un déni de service gratuit contre l'émetteur.
fn resolve_allowlist(
    state: &AppState,
    req: &SponsorAllowlistRequest,
) -> Result<ResolvedAllowlist, ApiError> {
    if req.add.is_empty() && req.remove.is_empty() {
        return Err(ApiError::InvalidField {
            field: "add/remove",
            reason: "au moins une adresse à inscrire ou à retirer".into(),
        });
    }
    if req
        .add
        .iter()
        .chain(&req.remove)
        .any(|a| a.trim().is_empty())
    {
        return Err(ApiError::InvalidField {
            field: "add/remove",
            reason: "adresse vide".into(),
        });
    }
    let current = crate::api_fn::market::resolve_meta_or_404(state, &req.asset_id)?;
    let message_hex = pms_types::sponsor_allowlist_update_signing_message(
        &state.settings.network.network_id,
        &req.asset_id,
        &req.add,
        &req.remove,
        current.sponsor_version,
    );
    Ok(ResolvedAllowlist {
        creator: current.creator,
        sponsor_version: current.sponsor_version,
        message_hex,
    })
}

/// `POST /v1/sponsor/allowlist/prepare` — message canonique à signer.
pub async fn sponsor_allowlist_prepare(
    State(state): State<AppState>,
    Json(req): Json<SponsorAllowlistRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let r = resolve_allowlist(&state, &req)?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "asset_id": req.asset_id,
            "creator": r.creator,
            "current_sponsor_version": r.sponsor_version,
            "add": req.add,
            "remove": req.remove,
            "message_hex": r.message_hex,
        })),
    ))
}

/// `POST /v1/sponsor/allowlist` — inscrit / retire des adresses, **autorisé par
/// la signature du `creator`**. Le consensus re-vérifie tout.
pub async fn sponsor_allowlist_update(
    State(state): State<AppState>,
    Json(req): Json<SponsorAllowlistRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let r = resolve_allowlist(&state, &req)?;
    let (auth_pubkey_hex, auth_signature_b64) = crate::api_fn::market::resolve_authorization(
        req.authorizer_private_key_b64.as_deref(),
        req.auth_pubkey_hex.as_deref(),
        req.auth_signature_b64.as_deref(),
        &r.message_hex,
        &r.creator,
        "asset creator",
        state.is_restricted(),
    )?;

    let block_id = forge_persist_plain(
        &state,
        PlainPayload::SponsorAllowlistUpdate {
            asset_id: req.asset_id.clone(),
            add: req.add.clone(),
            remove: req.remove.clone(),
            auth_pubkey_hex,
            auth_signature_b64,
        },
        "SponsorAllowlistUpdate",
    )
    .await?;

    Ok((
        StatusCode::OK,
        Json(json!({
            "status": "ok",
            "asset_id": req.asset_id,
            "added": req.add.len(),
            "removed": req.remove.len(),
            "block_id": block_id,
        })),
    ))
}

/// `GET /v1/sponsor/allowlist/{asset_id}` — identités inscrites.
///
/// Public, comme la politique : un utilisateur doit pouvoir vérifier AVANT de
/// transiger s'il sera sponsorisé ou s'il lui faudra du PMS. Ce sont des
/// **identités** (`address_identity`), pas les adresses telles que soumises —
/// une même clé pouvant être inscrite sous trois formes, seule l'identité est
/// stable.
pub async fn get_sponsor_allowlist(
    State(state): State<AppState>,
    Path(asset_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    use pms_storage::SponsorAllowlistStorage;
    // 404 sur un asset inconnu, comme `GET /v1/sponsor/policy/{asset_id}`.
    // Répondre `200 {"count": 0}` était pire qu'inélégant : un client ne
    // pouvait pas distinguer « cet asset n'a personne d'inscrit » de « cet
    // asset n'existe pas » — donc une faute de frappe dans l'`asset_id` se
    // lisait comme une allowlist vide, et l'émetteur en concluait que ses
    // inscriptions n'avaient pas pris.
    let meta = resolve_meta(&state, &asset_id).ok_or_else(|| ApiError::NotFound {
        kind: "asset",
        id: asset_id.clone(),
    })?;
    let identities =
        state
            .store
            .list_sponsor_allowed(&asset_id)
            .map_err(|e| ApiError::StorageError {
                reason: e.to_string(),
            })?;
    let allowlist_only = meta
        .sponsor_limits
        .map(|l| l.allowlist_only)
        .unwrap_or(false);
    Ok((
        StatusCode::OK,
        Json(json!({
            "asset_id": asset_id,
            // Sans ce drapeau, une allowlist peuplée peut donner l'illusion
            // qu'elle est opposable alors que la politique ne l'active pas.
            "allowlist_only": allowlist_only,
            "count": identities.len(),
            "identities": identities,
        })),
    ))
}
