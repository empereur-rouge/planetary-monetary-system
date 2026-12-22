//! Lectures sous le profil `closed_loop` (0.35.0 phase A5).
//!
//! En profil `open`, rien ne change : les routes publiques restent publiques.
//! Sous `closed_loop`, chaque route de lecture appartient à une **classe**
//! ([`ReadClass`]) posée en `route_layer` par `closed_loop_read_gate` :
//!
//! | Classe | Qui passe |
//! |---|---|
//! | [`ReadClass::ApiKey`] | token admin, ou clé API valide (scope de la route) |
//! | [`ReadClass::Ledger`] | token admin, ou clé API portant **aussi** le scope [`LEDGER_READ_SCOPE`] |
//! | [`ReadClass::Owner`] | token admin, clé `ledger_read`, ou clé API **+ preuve de propriétaire** fraîche |
//!
//! Hors classe, restent publiques : `/livez`, `/live`, `/healthz`, `/ready`,
//! `/v1/governance/{pending,history}`, `/v1/acceptors` (le droit de sortie
//! informée et la composition du réseau) et `/v1/liabilities/latest` (l'
//! empreinte de l'engagement de passif, 0.39.0 B5).
//!
//! **Fail-closed.** Le profil est lu sur le ledger **main**
//! ([`AppState::launch_profile`]) : une config illisible vaut `closed_loop`,
//! et un TOML qui attend `closed_loop` (`[launch] profile`) suffit à garder les
//! lectures avant même que le DAG l'ait adopté. Le
//! store de clés vide du mode Dev (qui laisse tout passer en `open`) n'ouvre
//! AUCUNE lecture gardée : seul le token admin ou une vraie clé le fait.
//!
//! ## Preuve de propriétaire
//!
//! Trois en-têtes : [`OWNER_PUBKEY_HEADER`] (pubkey secp256k1 SEC1 hex),
//! [`OWNER_TS_HEADER`] (ms epoch) et [`OWNER_SIG_HEADER`] (ECDSA DER base64)
//! sur [`owner_read_signing_message`], qui lie le réseau, la méthode, le chemin
//! **tel qu'envoyé** (préfixe `/l/{id}` compris) avec sa query, le SHA-256 du
//! corps, la pubkey et l'horodatage. La pubkey doit posséder CHAQUE adresse que
//! la requête interroge ([`OwnerSubject`]) au sens de
//! [`pms_core::validations::ownership::unlock_matches_address`]. Une adresse
//! multisig ne peut donc être lue que par l'opérateur.
//!
//! Anti-rejeu : 5 min dans le passé (comme `/v1/register`), 1 min dans le
//! futur, puis une même preuve n'est acceptée qu'UNE fois (quota par clé API) : le cache est indexé par le message
//! signé (et non par la signature, malléable), donc deux requêtes identiques
//! d'un même propriétaire doivent porter deux horodatages distincts.

use super::state::AppState;
use crate::api_error::ApiError;
use axum::body::Body;
use axum::extract::{OriginalUri, Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

pub use crate::api_keys::LEDGER_READ_SCOPE;

/// En-tête : clé publique secp256k1 (SEC1 hex) du propriétaire.
pub const OWNER_PUBKEY_HEADER: &str = "x-pms-owner-pubkey";
/// En-tête : horodatage de la preuve, en millisecondes epoch.
pub const OWNER_TS_HEADER: &str = "x-pms-owner-ts";
/// En-tête : signature ECDSA (DER, base64) de [`owner_read_signing_message`].
pub const OWNER_SIG_HEADER: &str = "x-pms-owner-sig";

/// Âge maximal d'une preuve (5 min), comme `/v1/register`.
pub const OWNER_PROOF_FRESHNESS_MS: i64 = 300_000;

/// Avance maximale d'une preuve sur l'horloge du nœud (1 min).
pub const OWNER_PROOF_FUTURE_SKEW_MS: i64 = 60_000;

/// Preuves retenues PAR CLÉ API dans le cache anti-rejeu. Seules des preuves
/// VALIDES y entrent (signature vérifiée d'abord), et chacune en sort après la
/// fenêtre. Une clé qui atteint son quota est refusée (`5001`) — elle seule :
/// une clé ne peut pas saturer le cache des autres. Le total est borné par
/// (nombre de clés émises par l'opérateur) × ce quota.
const OWNER_PROOFS_PER_KEY: usize = 20_000;

/// Ce qu'une route attend sous `closed_loop`. Voir le tableau du module.
#[derive(Clone, Copy, Debug)]
pub enum ReadClass {
    /// Une clé API valide (ou le token admin).
    ApiKey,
    /// Le registre brut : clé portant [`LEDGER_READ_SCOPE`] (ou le token admin).
    Ledger,
    /// Les données d'une adresse : clé `ledger_read`, token admin, ou clé API +
    /// preuve du propriétaire de chaque adresse désignée par le sujet.
    Owner(OwnerSubject),
}

/// Où une route lit l'adresse (ou les adresses) qu'elle sert.
#[derive(Clone, Copy, Debug)]
pub enum OwnerSubject {
    /// `/v1/wallet/{address}/…` : le troisième segment du chemin.
    WalletPath,
    /// Paramètre de query, liste séparée par des virgules ; toutes ses
    /// occurrences sont prises (un paramètre répété ne masque rien).
    QueryList(&'static str),
    /// Champs texte du corps JSON ; chacun présent est un sujet.
    BodyFields(&'static [&'static str]),
}

/// Ce que l'authentification par clé API a établi pour la requête. Posé en
/// extension par `require_api_key` ; recalculé par la garde sur les routes
/// qui n'ont pas cette couche.
#[derive(Clone, Debug)]
pub(crate) enum ReadPrincipal {
    /// Token admin valide.
    Admin,
    /// Clé API valide, avec ses scopes.
    Key {
        /// Identifiant de la clé (quota du cache anti-rejeu, par clé).
        key_id: String,
        /// La clé porte-t-elle [`LEDGER_READ_SCOPE`] ?
        ledger_read: bool,
        /// Ses scopes, pour le message d'erreur `1040`.
        scopes: Vec<String>,
    },
    /// Aucune identité : store de clés vide en mode Dev.
    Anonymous,
}

/// Message canonique d'une preuve de propriétaire (hex d'un SHA-256 séparé par
/// domaine, comme les autres messages signés du moteur). `path_and_query` est
/// le chemin tel que le client l'envoie, query comprise (ex.
/// `/l/eden/v1/wallet/8e1…/activity?limit=10`).
///
/// # Examples
///
/// ```
/// use pms_server::api::read_gate::owner_read_signing_message;
/// let a = owner_read_signing_message("pms-dev", "GET", "/v1/wallet/x/utxos", b"", "04ab", 1);
/// let b = owner_read_signing_message("pms-dev", "GET", "/v1/wallet/y/utxos", b"", "04ab", 1);
/// assert_eq!(a.len(), 64);
/// assert_ne!(a, b, "the path is bound");
/// ```
pub fn owner_read_signing_message(
    network_id: &str,
    method: &str,
    path_and_query: &str,
    body: &[u8],
    pubkey_hex: &str,
    ts_ms: i64,
) -> String {
    let mut h = Sha256::new();
    h.update(b"PMS_OWNER_READ_v1|");
    h.update(network_id.as_bytes());
    h.update(b"|");
    h.update(method.as_bytes());
    h.update(b"|");
    h.update(path_and_query.as_bytes());
    h.update(b"|");
    h.update(Sha256::digest(body));
    h.update(b"|");
    h.update(pubkey_hex.as_bytes());
    h.update(b"|");
    h.update(ts_ms.to_le_bytes());
    hex::encode(h.finalize())
}

/// Garde des lectures `closed_loop`, posée en `route_layer` avec sa classe :
/// `middleware::from_fn_with_state((state, ReadClass::Ledger), closed_loop_read_gate)`.
/// Sans effet en profil `open`.
pub(super) async fn closed_loop_read_gate(
    State((state, class)): State<(AppState, ReadClass)>,
    mut request: Request,
    next: Next,
) -> Response {
    if !reads_are_closed(&state) {
        return next.run(request).await;
    }
    // Posé par `require_api_key` (plus externe) ; seule cette garde le relit.
    let principal = match request.extensions_mut().remove::<ReadPrincipal>() {
        Some(p) => p,
        None => {
            // Routes publiques en profil `open` : authentifier ici, sans copier
            // les en-têtes (aucune référence à `request` ne traverse l'await).
            let (parts, body) = request.into_parts();
            let auth =
                super::middleware::authenticate_api_key(&state, &parts.headers, parts.uri.path())
                    .await;
            request = Request::from_parts(parts, body);
            match auth {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            }
        }
    };
    let (key_id, ledger_read, scopes) = match principal {
        ReadPrincipal::Admin => return next.run(request).await,
        ReadPrincipal::Anonymous => return ApiError::MissingAuth.into_response(),
        ReadPrincipal::Key {
            key_id,
            ledger_read,
            scopes,
        } => (key_id, ledger_read, scopes),
    };
    match class {
        ReadClass::ApiKey => next.run(request).await,
        ReadClass::Ledger | ReadClass::Owner(_) if ledger_read => next.run(request).await,
        ReadClass::Ledger => ApiError::InsufficientScope {
            required: LEDGER_READ_SCOPE.to_string(),
            granted: scopes,
        }
        .into_response(),
        ReadClass::Owner(subject) => match verify_owner_proof(&state, subject, &key_id, request).await {
            Ok(request) => next.run(request).await,
            Err(e) => e.into_response(),
        },
    }
}

/// Vérifie la preuve de propriétaire et rend la requête (corps remis en place).
async fn verify_owner_proof(
    state: &AppState,
    subject: OwnerSubject,
    key_id: &str,
    request: Request,
) -> Result<Request, ApiError> {
    let headers = request.headers();
    let header = |name: &str| -> Result<Option<String>, ApiError> {
        match headers.get(name) {
            None => Ok(None),
            Some(v) => v.to_str().map(|s| Some(s.trim().to_string())).map_err(|_| {
                ApiError::InvalidField {
                    field: "owner proof",
                    reason: "header contains non-ASCII bytes".into(),
                }
            }),
        }
    };
    let (Some(pubkey), Some(ts), Some(sig)) = (
        header(OWNER_PUBKEY_HEADER)?,
        header(OWNER_TS_HEADER)?,
        header(OWNER_SIG_HEADER)?,
    ) else {
        return Err(ApiError::OwnerProofRequired);
    };
    if pubkey.len() > 200 || sig.len() > 200 {
        return Err(ApiError::InvalidField {
            field: "owner proof",
            reason: "pubkey or signature too long".into(),
        });
    }
    let ts_ms: i64 = ts.parse().map_err(|_| ApiError::InvalidField {
        field: OWNER_TS_HEADER,
        reason: "must be an integer (ms since epoch)".into(),
    })?;
    let now = pms_utils::ts_ms() as i64;
    // i128 : un ts hostile (i64::MIN/MAX) ne fait pas déborder la différence.
    // Passé : 5 min. Futur : 1 min seulement — un ts en avance prolongerait la
    // vie de l'entrée dans le cache anti-rejeu.
    let skew = now as i128 - ts_ms as i128;
    if skew > OWNER_PROOF_FRESHNESS_MS as i128 || -skew > OWNER_PROOF_FUTURE_SKEW_MS as i128 {
        return Err(ApiError::ReplayDetected {
            reason: "owner proof timestamp outside the freshness window".into(),
        });
    }

    let sent_uri = request
        .extensions()
        .get::<OriginalUri>()
        .map(|o| o.0.clone())
        .unwrap_or_else(|| request.uri().clone());
    let path_and_query = sent_uri
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| sent_uri.path().to_string());
    let method = request.method().as_str().to_string();

    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, state.settings.limits.max_body_bytes)
        .await
        .map_err(|_| ApiError::InvalidField {
            field: "body",
            reason: "unreadable or larger than the body limit".into(),
        })?;

    let msg = owner_read_signing_message(
        &state.settings.network.network_id,
        &method,
        &path_and_query,
        &bytes,
        &pubkey,
        ts_ms,
    );
    pms_core::validations::signature::verify_detached_signature(msg.as_bytes(), &pubkey, &sig)
        .map_err(|e| ApiError::SignatureMismatch {
            reason: format!("owner read proof: {e}"),
        })?;

    let subjects = owner_subjects(subject, &parts.uri, &bytes)?;
    if subjects.is_empty() {
        return Err(ApiError::InvalidField {
            field: "address",
            reason: "the request names no address".into(),
        });
    }
    if let Some(foreign) = subjects
        .iter()
        .find(|a| !pms_core::validations::ownership::unlock_matches_address(&pubkey, a))
    {
        return Err(ApiError::Forbidden {
            reason: format!("owner proof key does not control {foreign}"),
        });
    }

    consume_owner_proof(key_id, &msg, ts_ms, now)?;
    Ok(Request::from_parts(parts, Body::from(bytes)))
}

/// Adresses désignées par la requête. Le chemin et la query sont ceux que voit
/// le routeur interne (préfixe `/l/{id}` déjà retiré) : ce sont ceux que les
/// handlers extraient.
fn owner_subjects(
    subject: OwnerSubject,
    uri: &http::Uri,
    body: &[u8],
) -> Result<Vec<String>, ApiError> {
    match subject {
        OwnerSubject::WalletPath => {
            let mut seg = uri.path().split('/');
            // "", "v1", "wallet", "{address}", …
            match (seg.next(), seg.next(), seg.next(), seg.next()) {
                (Some(""), Some("v1"), Some("wallet"), Some(addr)) if !addr.is_empty() => {
                    Ok(vec![addr.to_string()])
                }
                _ => Ok(Vec::new()),
            }
        }
        OwnerSubject::QueryList(name) => {
            let pairs = uri
                .query()
                .map(|q| {
                    axum::extract::Query::<Vec<(String, String)>>::try_from_uri(
                        &format!("/?{q}").parse::<http::Uri>().unwrap_or_default(),
                    )
                    .map(|axum::extract::Query(v)| v)
                    .map_err(|_| ApiError::InvalidField {
                        field: "query",
                        reason: "malformed query string".into(),
                    })
                })
                .transpose()?
                .unwrap_or_default();
            Ok(pairs
                .into_iter()
                .filter(|(k, _)| k == name)
                .flat_map(|(_, v)| {
                    v.split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .collect::<Vec<_>>()
                })
                .collect())
        }
        OwnerSubject::BodyFields(fields) => {
            let v: serde_json::Value = serde_json::from_slice(body)
                .map_err(|e| ApiError::MalformedJson(e.to_string()))?;
            let mut out = Vec::new();
            for f in fields {
                match v.get(f) {
                    None | Some(serde_json::Value::Null) => {}
                    Some(serde_json::Value::String(s)) => out.push(s.clone()),
                    Some(_) => {
                        return Err(ApiError::InvalidField {
                            field: "address",
                            reason: format!("`{f}` must be a string"),
                        });
                    }
                }
            }
            Ok(out)
        }
    }
}

/// Les lectures sont-elles gardées ? Oui si le DAG est en `closed_loop`
/// (illisible ⇒ oui, cf. [`AppState::launch_profile`]) **ou si le TOML
/// l'attend** : un suiveur pas encore synchronisé, ou un DAG sans config
/// écrite (défaut `open`), ne sert pas une seule lecture ouverte.
fn reads_are_closed(state: &AppState) -> bool {
    use pms_config::LaunchProfile::ClosedLoop;
    state.settings.launch.profile == Some(ClosedLoop) || state.launch_profile() == ClosedLoop
}

/// Preuves déjà acceptées. Une table PLATE indexée par le SHA-256 du message
/// signé (unicité globale, toutes clés API confondues, en O(1)) ; un compteur
/// par clé API pour le quota. Global au processus (un moteur par processus ;
/// le message lie le réseau).
#[derive(Default)]
struct OwnerProofCache {
    /// digest → (fin de validité ms, clé API qui l'a présentée).
    seen: HashMap<[u8; 32], (i64, String)>,
    /// Preuves encore retenues, par clé API.
    per_key: HashMap<String, usize>,
    /// Prochaine purge des entrées expirées (ms).
    next_prune_ms: i64,
}

/// Intervalle entre deux purges du cache anti-rejeu.
const OWNER_PROOF_PRUNE_EVERY_MS: i64 = 30_000;

static OWNER_PROOFS_SEEN: LazyLock<Mutex<OwnerProofCache>> =
    LazyLock::new(|| Mutex::new(OwnerProofCache::default()));

/// Accepte une preuve une seule fois. Indexé par le MESSAGE signé, pas par la
/// signature : une signature ECDSA malléable (`s` ↔ `n − s`) ne rouvre pas le
/// rejeu. Le message ne dépend pas de la clé API : une preuve rejouée avec une
/// AUTRE clé est refusée aussi. Une clé à son quota est refusée (`5001`) —
/// elle seule.
fn consume_owner_proof(key_id: &str, msg: &str, ts_ms: i64, now: i64) -> Result<(), ApiError> {
    let digest: [u8; 32] = Sha256::digest(msg.as_bytes()).into();
    let mut cache = OWNER_PROOFS_SEEN
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let c = &mut *cache;
    if c.seen.contains_key(&digest) {
        return Err(ApiError::ReplayDetected {
            reason: "owner proof already used".into(),
        });
    }
    if now >= c.next_prune_ms {
        let per_key = &mut c.per_key;
        c.seen.retain(|_, (expiry, key)| {
            let keep = *expiry >= now;
            if !keep {
                if let Some(n) = per_key.get_mut(key.as_str()) {
                    *n = n.saturating_sub(1);
                }
            }
            keep
        });
        c.per_key.retain(|_, n| *n > 0);
        c.next_prune_ms = now.saturating_add(OWNER_PROOF_PRUNE_EVERY_MS);
    }
    let held = c.per_key.get(key_id).copied().unwrap_or(0);
    if held >= OWNER_PROOFS_PER_KEY {
        return Err(ApiError::RateLimited);
    }
    c.seen.insert(
        digest,
        (ts_ms.saturating_add(OWNER_PROOF_FRESHNESS_MS), key_id.to_string()),
    );
    *c.per_key.entry(key_id.to_string()).or_insert(0) += 1;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subjects_from_path_query_and_body() {
        let uri: http::Uri = "/v1/wallet/8e1abc/activity?limit=5".parse().unwrap();
        let s = owner_subjects(OwnerSubject::WalletPath, &uri, b"").unwrap();
        println!("WalletPath → {s:?}");
        assert_eq!(s, vec!["8e1abc".to_string()]);

        let uri: http::Uri = "/v1/activity/stream?addresses=a1,%20a2&addresses=a3"
            .parse()
            .unwrap();
        let s = owner_subjects(OwnerSubject::QueryList("addresses"), &uri, b"").unwrap();
        println!("QueryList (repeated param) → {s:?}");
        assert_eq!(s, vec!["a1", "a2", "a3"], "every occurrence is a subject");

        let body = br#"{"address":"8e1x","public_key_hex":"04ab","ledger_id":"eden"}"#;
        let s = owner_subjects(
            OwnerSubject::BodyFields(&["address", "public_key_hex"]),
            &"/v1/balance".parse().unwrap(),
            body,
        )
        .unwrap();
        println!("BodyFields → {s:?}");
        assert_eq!(s, vec!["8e1x", "04ab"]);

        let err = owner_subjects(
            OwnerSubject::BodyFields(&["address"]),
            &"/v1/balance".parse().unwrap(),
            br#"{"address":["a","b"]}"#,
        )
        .unwrap_err();
        println!("non-string field → code {}", err.code());
        assert_eq!(err.code(), 2030, "InvalidField");
    }

    #[test]
    fn a_proof_is_accepted_once_whatever_its_signature_bytes() {
        let msg = owner_read_signing_message("net", "GET", "/v1/wallet/a/utxos", b"", "04aa", 42);
        let now = 42;
        assert!(consume_owner_proof("key_a", &msg, 42, now).is_ok());
        let again = consume_owner_proof("key_a", &msg, 42, now).unwrap_err();
        println!("second use → {} ({})", again.code(), again.internal_detail());
        assert_eq!(again.code(), 4002);
        let other_key = consume_owner_proof("key_b", &msg, 42, now).unwrap_err();
        println!("same proof under another API key → {}", other_key.code());
        assert_eq!(other_key.code(), 4002, "the replay check spans every key");
        let other_ts = owner_read_signing_message("net", "GET", "/v1/wallet/a/utxos", b"", "04aa", 43);
        assert!(consume_owner_proof("key_a", &other_ts, 43, now).is_ok(), "a new ts is a new proof");
    }
}
