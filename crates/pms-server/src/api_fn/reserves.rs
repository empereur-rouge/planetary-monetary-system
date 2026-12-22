//! Preuve de réserves ancrée (protocole 2.6).
//!
//! Calcule périodiquement (ou à la demande) un snapshot agrégé de l'état
//! UTXO du ledger — `state_root` SHA-256 + supply totale par asset — et
//! l'ancre dans le DAG via un bloc [`PlainPayload::ReserveSnapshot`] signé
//! Coordinator. Un vérificateur indépendant recompute le root depuis le même
//! état et compare : tout mismatch prouve une divergence.
//!
//! ## Endpoints
//!
//! | Méthode | Path | Catégorie |
//! |---|---|---|
//! | `GET`  | `/v1/reserves/latest`     | public (lecture) |
//! | `POST` | `/admin/reserves/snapshot`| `admin_writable` (produit un bloc) |
//! | `POST` | `/admin/reserves/verify`  | `admin_recovery` (lecture seule) |
//!
//! ## Cohérence du calcul
//!
//! L'itération RocksDB du CF `utxo` se fait sur UN itérateur (vue
//! point-in-time consistante) : le `state_root`, les totaux par asset et les
//! arbres de passif proviennent du même instantané — pas de course avec les
//! blocs en cours d'écriture.
//!
//! ## Preuve de passif (0.39.0 B5)
//!
//! Avec `[reserves] liabilities = true` (défaut), la même passe agrège les
//! soldes par `(actif, address_identity)` et construit un arbre de Merkle à
//! somme par actif ([`pms_liabilities`]). Le bloc porte l'engagement signé
//! (`ReserveSnapshot.liabilities`) ; le fichier qui sert les preuves est géré
//! par [`crate::api_fn::liabilities`].

use crate::api::AppState;
use crate::api_fn::{liabilities, tx_helpers};
use crate::helper::is_admin_authorized;
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use pms_types::{PayloadEnvelope, PlainPayload};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;

/// Tag de domaine du hash de réserves (versionné).
const RESERVES_DOMAIN_TAG: &[u8] = b"pms-reserves-v1";

/// Résultat du calcul de réserves (état disque, point-in-time).
#[derive(Debug, Clone)]
pub struct ReserveComputation {
    /// SHA-256 (hex) de l'itération ordonnée clé+valeur du CF `utxo`.
    pub state_root: String,
    /// Supply totale par asset (`None` = natif du ledger).
    pub total_supply: Vec<(Option<String>, String)>,
    /// Nombre d'UTXOs couverts.
    pub utxo_count: u64,
    /// Arbres de passif par actif (natif d'abord) et leur sel, si demandés.
    pub liabilities: Option<(pms_liabilities::Salt, Vec<pms_liabilities::AssetTree>)>,
}

/// Calcule `state_root` + totaux par asset depuis le CF `utxo` RocksDB
/// (autoritaire, jamais pruné), et les arbres de passif si
/// `with_liabilities`. Tourne sur le pool blocking de tokio — l'itération
/// complète peut prendre plusieurs secondes sur un gros set.
///
/// Un montant d'UTXO illisible fait échouer le calcul (corruption : on
/// n'ancre pas un total faux).
pub async fn compute_reserves(
    store: Arc<pms_storage::rocks_store::store::RocksStore>,
    with_liabilities: bool,
) -> Result<ReserveComputation, String> {
    tokio::task::spawn_blocking(move || -> Result<ReserveComputation, String> {
        use std::sync::mpsc;
        const STREAM_BUFFER: usize = 10_000;

        let (tx, rx) = mpsc::sync_channel(STREAM_BUFFER);
        let store_for_stream = store.clone();
        let producer = std::thread::Builder::new()
            .name("reserves-stream".into())
            .spawn(move || store_for_stream.stream_all_utxos(tx))
            .map_err(|e| format!("spawn reserves stream thread: {e}"))?;

        let mut hasher = Sha256::new();
        hasher.update(RESERVES_DOMAIN_TAG);
        let mut totals: HashMap<Option<String>, Decimal> = HashMap::new();
        let mut count: u64 = 0;
        let mut builder = with_liabilities.then(pms_liabilities::LiabilityBuilder::default);
        let mut stream_err: Option<String> = None;

        // L'ordre d'itération RocksDB (clés triées) rend le hash déterministe
        // pour un état donné, sans tri en RAM.
        while let Ok((txid, idx, uv)) = rx.recv() {
            hasher.update(txid.as_bytes());
            hasher.update(b"#");
            hasher.update(idx.to_be_bytes());
            hasher.update(b"|");
            // Ré-encode la valeur (au lieu de hasher les bytes bruts du CF) :
            // CANONICALISE volontairement — un UTXO legacy (sans champs
            // lkd/cond/cat) hashe identique à sa ré-écriture moderne. Coût :
            // un decode+encode JSON par UTXO, périodique (interval_secs),
            // sur le blocking pool. Changer pour les bytes bruts changerait
            // la définition du state_root → interdit après le 1er ancrage.
            let val_json = serde_json::to_vec(&uv).map_err(|e| format!("serialize utxo: {e}"))?;
            hasher.update(&val_json);
            hasher.update(b";");

            let Ok(amount) = Decimal::from_str(&uv.amount) else {
                stream_err = Some(format!("utxo {txid}#{idx}: unreadable amount"));
                break;
            };
            let total = totals.entry(uv.asset_id.clone()).or_insert(Decimal::ZERO);
            // Somme exacte : `checked_add` arrondirait au-delà de 96 bits de
            // mantisse au lieu d'échouer (revue de sécurité B5).
            let Some(sum) = pms_liabilities::exact_add(*total, amount) else {
                stream_err = Some(format!("supply overflow on asset {:?}", uv.asset_id));
                break;
            };
            *total = sum;
            if let Some(b) = builder.as_mut() {
                let identity = pms_types::address_identity(&uv.address);
                if let Err(e) = b.add(uv.asset_id.as_deref(), &identity, amount) {
                    stream_err = Some(format!("utxo {txid}#{idx}: liabilities: {e}"));
                    break;
                }
            }
            count += 1;
        }
        // Une sortie anticipée lâche le récepteur : le producteur s'arrête.
        drop(rx);

        producer
            .join()
            .map_err(|_| "reserves stream thread panicked".to_string())?
            .map_err(|e| format!("stream_all_utxos: {e}"))?;
        if let Some(e) = stream_err {
            return Err(e);
        }

        let liabilities = match builder {
            Some(b) => {
                let salt: pms_liabilities::Salt = rand::random();
                let trees = b.finish(&salt).map_err(|e| format!("liabilities: {e}"))?;
                Some((salt, trees))
            }
            None => None,
        };

        // Totaux triés (asset natif d'abord, puis ordre lexicographique) pour
        // un payload déterministe.
        let mut total_supply: Vec<(Option<String>, String)> = totals
            .into_iter()
            .map(|(asset, total)| (asset, total.to_string()))
            .collect();
        total_supply.sort();

        Ok(ReserveComputation {
            state_root: hex::encode(Sha256::digest(hasher.finalize())),
            total_supply,
            utxo_count: count,
            liabilities,
        })
    })
    .await
    .map_err(|e| format!("compute_reserves join: {e}"))?
}

/// Refuse d'ancrer des arbres dont le total n'est pas exactement la supply de
/// chaque actif (actifs à supply nulle exclus) : le consensus refuserait le
/// bloc. Une erreur ici dit pourquoi, au lieu d'un refus de consensus.
fn ensure_trees_cover_supply(
    trees: &[pms_liabilities::AssetTree],
    supply: &[(Option<String>, String)],
) -> Result<(), String> {
    let nonzero: Vec<(Option<&str>, Decimal)> = supply
        .iter()
        .filter_map(|(a, t)| {
            let t = Decimal::from_str(t).ok()?;
            (!t.is_zero()).then_some((a.as_deref(), t))
        })
        .collect();
    let covered = nonzero.len() == trees.len()
        && nonzero
            .iter()
            .zip(trees)
            .all(|((a, t), tree)| *a == tree.asset_id() && *t == tree.root().sum);
    if covered {
        Ok(())
    } else {
        Err("liabilities trees do not add up to the supply; snapshot not anchored".into())
    }
}

/// Échec d'un snapshot de réserves.
#[derive(Debug)]
pub enum SnapshotError {
    /// Un autre snapshot de ce ledger est en cours (verrou
    /// [`liabilities::snapshot_lock`]).
    Busy,
    /// Le calcul, l'ancrage ou la publication a échoué.
    Failed(String),
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SnapshotError::Busy => f.write_str("a reserve snapshot is already running"),
            SnapshotError::Failed(e) => f.write_str(e),
        }
    }
}

impl From<String> for SnapshotError {
    fn from(e: String) -> Self {
        SnapshotError::Failed(e)
    }
}

/// Calcule les réserves, ancre le bloc `ReserveSnapshot` dans le DAG et
/// enregistre le pointeur de commodité. Partagé entre la tâche périodique
/// (`spawn_reserve_snapshot_task`) et `POST /admin/reserves/snapshot`.
///
/// Avec la preuve de passif, l'ordre est : calcul → engagement signé → bloc
/// forgé → fichier écrit (temporaire) → bloc persisté → fichier publié →
/// pointeur. Un fichier qui ne s'écrit pas empêche l'ancrage ; un ancrage
/// refusé supprime le fichier.
///
/// Un seul snapshot à la fois par ledger ([`SnapshotError::Busy`] sinon). Si
/// le fichier ne se publie pas après l'ancrage, le pointeur n'avance pas : la
/// racine annoncée reste celle dont les preuves se servent, et le fichier
/// temporaire est récupéré au snapshot suivant
/// ([`liabilities::recover_orphans`]).
pub async fn perform_reserve_snapshot(state: &AppState) -> Result<Value, SnapshotError> {
    let dir = liabilities::liabilities_dir(&state.store);
    let lock = liabilities::snapshot_lock(&dir);
    let _one_snapshot = lock.try_lock_owned().map_err(|_| SnapshotError::Busy)?;
    liabilities::recover_orphans(state.store.clone(), dir.clone()).await;

    let with_liabilities = state.settings.reserves.liabilities;
    let computation = compute_reserves(state.store.clone(), with_liabilities).await?;
    let computed_at_ms = pms_core::utxo::current_time_ms();

    let commitment = match &computation.liabilities {
        Some((_, trees)) => {
            ensure_trees_cover_supply(trees, &computation.total_supply)?;
            let mut c = pms_liabilities::LiabilityCommitment::unsigned(
                &state.settings.network.network_id,
                &state.ledger_id,
                computed_at_ms,
                state.node_wallet.public_key_hex(),
                trees,
            );
            c.signature = state
                .node_wallet
                .sign(&c.signing_message())
                .map_err(|e| format!("liabilities commitment sign error: {e:?}"))?;
            Some(c)
        }
        None => None,
    };

    let payload = PayloadEnvelope::Plain(PlainPayload::ReserveSnapshot {
        state_root: computation.state_root.clone(),
        total_supply: computation.total_supply.clone(),
        utxo_count: computation.utxo_count,
        computed_at_ms,
        liabilities: commitment.clone(),
    });

    let adapter = state.srv.adapter_arc();
    let parents = tx_helpers::get_block_parents(&state.store, &state.settings).await?;
    let wb = tx_helpers::forge_and_sign_block(
        Some(payload),
        parents,
        &adapter,
        &state.node_wallet,
        &state.settings,
        Some("Reserves: snapshot"),
    )
    .await?;

    // Fichier du snapshot de passif, écrit AVANT l'ancrage.
    let pending = if let (Some((salt, trees)), Some(c)) = (computation.liabilities, &commitment) {
        let snap = pms_liabilities::LiabilitySnapshot::new(wb.id.clone(), salt, c.clone(), trees)
            .map_err(|e| format!("liabilities snapshot: {e}"))?;
        let snap = Arc::new(snap);
        let tmp = liabilities::write_pending(dir.clone(), snap.clone()).await?;
        Some((dir, tmp, snap))
    } else {
        None
    };

    let persisted = tx_helpers::persist_and_broadcast(state, &wb).await;
    let refusal = match persisted {
        Ok(pms_storage::PutResult::Inserted) => None,
        Ok(pms_storage::PutResult::Rejected(reason)) => {
            Some(format!("ReserveSnapshot block rejected: {reason}"))
        }
        Ok(other) => Some(format!("unexpected persist result: {other:?}")),
        Err(e) => Some(e),
    };
    if let Some(err) = refusal {
        if let Some((_, tmp, snap)) = pending {
            liabilities::discard(tmp).await;
            // L'arbre refusé (des millions de chaînes) se libère hors du runtime.
            tokio::task::spawn_blocking(move || drop(snap));
        }
        return Err(err.into());
    }

    let leaf_count = pending.as_ref().map(|(_, _, snap)| snap.leaf_count());
    if let Some((dir, tmp, snap)) = pending {
        // Le bloc est ancré. Sans fichier publié, le pointeur ne bouge pas :
        // on n'annonce pas une racine dont on ne sert pas les preuves.
        if let Err(e) =
            liabilities::publish(dir, tmp, snap, state.settings.reserves.liabilities_retain).await
        {
            return Err(SnapshotError::Failed(format!(
                "block {} anchored but its liabilities file was not published (recovered at the next snapshot): {e}",
                wb.id
            )));
        }
    }

    let snapshot = json!({
        "block_id": wb.id,
        "state_root": computation.state_root,
        "total_supply": computation.total_supply,
        "utxo_count": computation.utxo_count,
        "computed_at_ms": computed_at_ms,
        "liabilities": commitment,
    });

    // Pointeur de commodité (le bloc DAG reste la preuve).
    if let Err(e) = state.store.record_reserve_snapshot(&snapshot.to_string()) {
        tracing::warn!("failed to record reserve snapshot pointer: {e}");
    }

    tracing::info!(
        "🏦 Reserve snapshot anchored: block={} root={} utxos={} liability_leaves={:?}",
        &wb.id[..16.min(wb.id.len())],
        &computation.state_root[..16],
        computation.utxo_count,
        leaf_count
    );

    Ok(snapshot)
}

/// GET /v1/reserves/latest — dernier snapshot ancré (lecture seule ; clé API
/// sous `closed_loop`).
///
/// L'engagement de passif n'y figure que par son empreinte
/// (`commitment_id`) : racines et nombre de feuilles ne sont servis qu'au
/// propriétaire d'une preuve (0.39.0 B5, revue de sécurité).
pub async fn get_latest_reserves(State(state): State<AppState>) -> impl IntoResponse {
    match state.store.latest_reserve_snapshot() {
        Ok(Some(json_str)) => match serde_json::from_str::<Value>(&json_str) {
            Ok(mut v) => {
                if let Some(c) = v.get("liabilities").filter(|c| !c.is_null()).cloned() {
                    let id = serde_json::from_value::<pms_liabilities::LiabilityCommitment>(c)
                        .map(|c| c.id())
                        .ok();
                    v["liabilities"] = json!({ "commitment_id": id });
                }
                (StatusCode::OK, Json(v))
            }
            Err(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": "corrupt reserve snapshot pointer"})),
            ),
        },
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({"error": "no reserve snapshot anchored yet"})),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": format!("storage error: {e}")})),
        ),
    }
}

/// POST /admin/reserves/snapshot — déclenche un snapshot immédiat
/// (`admin_writable` : produit un bloc DAG, gated par read-only).
pub async fn admin_snapshot_reserves(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !is_admin_authorized(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        );
    }
    match perform_reserve_snapshot(&state).await {
        Ok(snapshot) => (StatusCode::OK, Json(snapshot)),
        Err(e @ SnapshotError::Busy) => (StatusCode::CONFLICT, Json(json!({"error": e.to_string()}))),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": e.to_string()})),
        ),
    }
}

/// POST /admin/reserves/verify — recompute les réserves depuis l'état disque
/// et compare au dernier snapshot ancré (`admin_recovery` : lecture seule,
/// utilisable même en read-only mode pour diagnostiquer).
pub async fn admin_verify_reserves(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !is_admin_authorized(&state, &headers) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "unauthorized"})),
        );
    }

    let anchored: Value = match state.store.latest_reserve_snapshot() {
        Ok(Some(s)) => serde_json::from_str(&s).unwrap_or(Value::Null),
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"error": "no reserve snapshot anchored yet"})),
            );
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": format!("storage error: {e}")})),
            );
        }
    };

    let live = match compute_reserves(state.store.clone(), false).await {
        Ok(c) => c,
        Err(e) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"error": e})));
        }
    };

    // Le root vit : l'état évolue entre deux snapshots. Le verify confirme
    // que le RECALCUL est cohérent : root identique ⟺ état identique. Si
    // l'état a bougé depuis l'ancrage, on rapporte les deux pour diagnostic.
    let anchored_root = anchored
        .get("state_root")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let matches = anchored_root == live.state_root;

    (
        StatusCode::OK,
        Json(json!({
            "match": matches,
            "anchored": anchored,
            "live": {
                "state_root": live.state_root,
                "total_supply": live.total_supply,
                "utxo_count": live.utxo_count,
            },
            "note": if matches {
                "state unchanged since last anchor — root verified"
            } else {
                "state has changed since last anchor (normal under activity); compare totals"
            },
        })),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(asset: Option<&str>, balances: &[(&str, &str)]) -> pms_liabilities::AssetTree {
        pms_liabilities::AssetTree::build(
            asset.map(str::to_owned),
            &[1u8; 32],
            balances
                .iter()
                .map(|(i, a)| (i.to_string(), Decimal::from_str(a).unwrap()))
                .collect(),
        )
        .unwrap()
    }

    /// Le moteur n'ancre pas des arbres que le consensus refuserait : ils
    /// doivent couvrir exactement la supply de chaque actif non nul.
    #[test]
    fn trees_must_add_up_to_the_supply_before_anchoring() {
        let trees = vec![tree(None, &[("a", "150"), ("b", "250")]), tree(Some("gold"), &[("c", "7")])];
        let supply = |n: &str, g: &str| vec![(None, n.to_string()), (Some("gold".to_string()), g.to_string())];
        assert_eq!(ensure_trees_cover_supply(&trees, &supply("400", "7")), Ok(()));
        let mut with_zero = supply("400", "7.0");
        with_zero.push((Some("silver".into()), "0".into()));
        assert_eq!(ensure_trees_cover_supply(&trees, &with_zero), Ok(()), "zero-supply assets have no tree");
        for (name, s) in [
            ("native off by one unit", supply("400.00000001", "7")),
            ("missing gold", vec![(None, "400".to_string())]),
            ("extra asset", { let mut x = supply("400", "7"); x.push((Some("silver".into()), "1".into())); x }),
        ] {
            let got = ensure_trees_cover_supply(&trees, &s);
            println!("{name:<24} → {got:?}");
            assert!(got.is_err(), "{name}");
        }
    }
}
