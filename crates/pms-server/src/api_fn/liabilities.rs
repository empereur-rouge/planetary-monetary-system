//! Preuve de passif (0.39.0 B5) : fichier de snapshot, cache et endpoints.
//!
//! Chaque `ReserveSnapshot` porte l'engagement signé d'un arbre de Merkle à
//! somme par actif ([`pms_liabilities`]). Ce module écrit le fichier qui sert
//! les preuves, garde le dernier arbre en RAM par ledger, et sert :
//!
//! | Méthode | Path | Classe `closed_loop` |
//! |---|---|---|
//! | `GET` | `/v1/liabilities/latest` | toujours publique (empreinte seulement) |
//! | `GET` | `/v1/wallet/{address}/liabilities/proof` | propriétaire (A5) |
//!
//! Fichiers : `<parent du dossier rocks>/liabilities/<prefix>/<block_id>.jsonl`,
//! sur le même volume que les données (comme `backups/`). Spécification :
//! `docs/LIABILITIES_B5.md`.

use crate::api::AppState;
use crate::api_error::ApiError;
use axum::Json;
use axum::extract::{Path, State};
use pms_liabilities::{LiabilityCommitment, LiabilitySnapshot, ProofBundle};
use pms_storage::rocks_store::store::RocksStore;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufReader, BufWriter};
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, LazyLock};

/// Extension des fichiers de snapshot de passif.
const SNAPSHOT_EXT: &str = "jsonl";

/// Tampon d'écriture du fichier (un fichier fait ~100 octets par feuille).
const WRITE_BUFFER_BYTES: usize = 1 << 20;

/// Dernier snapshot chargé, par dossier de ledger. Une entrée remplace la
/// précédente : seul le dernier snapshot sert des preuves.
static LATEST: LazyLock<Mutex<HashMap<PathBuf, Arc<LiabilitySnapshot>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Un verrou par dossier de ledger : deux snapshots (tâche périodique et
/// `POST /admin/reserves/snapshot`) ne s'écrivent jamais en même temps. Sans
/// lui, la publication de l'un pouvait effacer le fichier en cours de l'autre,
/// dont la racine était ensuite ancrée sans fichier (revue de sécurité B5).
static SNAPSHOT_LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Verrou des snapshots du dossier `dir` (voir [`SNAPSHOT_LOCKS`]).
pub fn snapshot_lock(dir: &FsPath) -> Arc<tokio::sync::Mutex<()>> {
    SNAPSHOT_LOCKS
        .lock()
        .entry(dir.to_path_buf())
        .or_default()
        .clone()
}

/// Un seul rechargement à froid à la fois : après un redémarrage, N preuves
/// demandées en même temps ne reconstruisent pas N arbres.
static COLD_LOAD: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

/// Installe `snap` en cache pour `dir`. L'ancien snapshot (des millions de
/// chaînes) est libéré hors du verrou, sur le pool bloquant.
fn install(dir: PathBuf, snap: Arc<LiabilitySnapshot>) {
    let old = LATEST.lock().insert(dir, snap);
    if let Some(old) = old {
        tokio::task::spawn_blocking(move || drop(old));
    }
}

/// Snapshot en cache pour `dir`, s'il est celui de `block_id`.
fn cached(dir: &FsPath, block_id: &str) -> Option<Arc<LiabilitySnapshot>> {
    LATEST
        .lock()
        .get(dir)
        .filter(|s| s.block_id == block_id)
        .cloned()
}

/// Dossier des snapshots de passif d'un store (un par préfixe de ledger).
pub fn liabilities_dir(store: &RocksStore) -> PathBuf {
    let prefix: String = store
        .prefix
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' })
        .collect();
    store.data_sibling_dir("liabilities").join(prefix)
}

/// Chemin du fichier d'un snapshot.
pub fn snapshot_path(dir: &FsPath, block_id: &str) -> PathBuf {
    dir.join(format!("{block_id}.{SNAPSHOT_EXT}"))
}

fn tmp_path(dir: &FsPath, block_id: &str) -> PathBuf {
    dir.join(format!("{block_id}.{SNAPSHOT_EXT}.tmp"))
}

/// Écrit le snapshot dans un fichier temporaire (synchronisé sur disque) et
/// rend son chemin. Appelé AVANT l'ancrage : on n'ancre pas une racine dont on
/// ne pourrait pas servir les preuves.
pub async fn write_pending(dir: PathBuf, snap: Arc<LiabilitySnapshot>) -> Result<PathBuf, String> {
    tokio::task::spawn_blocking(move || -> Result<PathBuf, String> {
        std::fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        let tmp = tmp_path(&dir, &snap.block_id);
        let file = std::fs::File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
        let mut w = BufWriter::with_capacity(WRITE_BUFFER_BYTES, file);
        snap.write_jsonl(&mut w)
            .map_err(|e| format!("write {}: {e}", tmp.display()))?;
        w.get_ref().sync_all().map_err(|e| format!("fsync: {e}"))?;
        Ok(tmp)
    })
    .await
    .map_err(|e| format!("write liabilities snapshot join: {e}"))?
}

/// Publie un snapshot ancré : renomme le fichier temporaire, garde les
/// `retain` plus récents, et installe l'arbre en cache.
pub async fn publish(
    dir: PathBuf,
    tmp: PathBuf,
    snap: Arc<LiabilitySnapshot>,
    retain: usize,
) -> Result<(), String> {
    let final_path = snapshot_path(&dir, &snap.block_id);
    let dir_for_prune = dir.clone();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        std::fs::rename(&tmp, &final_path)
            .map_err(|e| format!("rename {}: {e}", tmp.display()))?;
        prune(&dir_for_prune, &final_path, retain.max(1));
        Ok(())
    })
    .await
    .map_err(|e| format!("publish liabilities snapshot join: {e}"))??;
    install(dir, snap);
    Ok(())
}

/// Traite les fichiers temporaires laissés par un arrêt entre l'écriture et
/// la publication. À appeler sous [`snapshot_lock`] : aucun autre snapshot
/// n'écrit alors dans `dir`, donc chaque `.tmp` est orphelin.
///
/// - Son bloc est ancré : le fichier est renommé en `<block_id>.jsonl`. La
///   racine ancrée garde ses données (audit) ; le pointeur, lui, ne bouge
///   pas.
/// - Son bloc n'existe pas : l'ancrage n'a pas eu lieu, le fichier est
///   supprimé.
/// - Le store ne répond pas : le fichier est laissé tel quel.
pub async fn recover_orphans(store: Arc<RocksStore>, dir: PathBuf) {
    use pms_storage::DagStorage;
    let suffix = format!(".{SNAPSHOT_EXT}.tmp");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let orphans: Vec<(PathBuf, String)> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let id = name.strip_suffix(&suffix)?.to_string();
            Some((e.path(), id))
        })
        .collect();
    for (path, block_id) in orphans {
        match store.get_block(&block_id).await {
            Ok(Some(_)) => {
                let target = snapshot_path(&dir, &block_id);
                match std::fs::rename(&path, &target) {
                    Ok(()) => tracing::warn!(
                        "liabilities: recovered the file of anchored block {}",
                        &block_id[..16.min(block_id.len())]
                    ),
                    Err(e) => tracing::error!("liabilities: cannot recover {}: {e}", path.display()),
                }
            }
            Ok(None) => {
                if let Err(e) = std::fs::remove_file(&path) {
                    tracing::warn!("liabilities: cannot remove {}: {e}", path.display());
                }
            }
            Err(e) => tracing::error!(
                "liabilities: cannot check block {} of {}: {e}",
                &block_id[..16.min(block_id.len())],
                path.display()
            ),
        }
    }
}

/// Supprime un fichier temporaire après un ancrage refusé.
pub async fn discard(tmp: PathBuf) {
    let _ = tokio::task::spawn_blocking(move || std::fs::remove_file(tmp)).await;
}

/// Garde les `retain` fichiers publiés les plus récents (dont `keep`,
/// toujours). Les `.tmp` ne sont jamais touchés ici : ils relèvent de
/// [`recover_orphans`], qui sait si leur bloc est ancré.
fn prune(dir: &FsPath, keep: &FsPath, retain: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for p in entries.filter_map(Result::ok).map(|e| e.path()) {
        if p.extension().is_some_and(|x| x == SNAPSHOT_EXT) && p != keep {
            if let Some(t) = std::fs::metadata(&p).ok().and_then(|m| m.modified().ok()) {
                files.push((t, p));
            }
        }
    }
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, old) in files.into_iter().skip(retain.saturating_sub(1)) {
        if let Err(e) = std::fs::remove_file(&old) {
            tracing::warn!("liabilities: cannot prune {}: {e}", old.display());
        }
    }
}

/// Snapshot de `block_id` : depuis le cache, sinon rechargé du fichier (et
/// vérifié contre son engagement) puis mis en cache.
async fn load(dir: PathBuf, block_id: String) -> Result<Arc<LiabilitySnapshot>, String> {
    if let Some(s) = cached(&dir, &block_id) {
        return Ok(s);
    }
    let _one_at_a_time = COLD_LOAD.lock().await;
    // Un autre appel a pu charger le fichier pendant l'attente.
    if let Some(s) = cached(&dir, &block_id) {
        return Ok(s);
    }
    let path = snapshot_path(&dir, &block_id);
    let snap = tokio::task::spawn_blocking(move || -> Result<LiabilitySnapshot, String> {
        let f = std::fs::File::open(&path).map_err(|e| format!("open {}: {e}", path.display()))?;
        LiabilitySnapshot::read_jsonl(BufReader::new(f))
            .map_err(|e| format!("load {}: {e}", path.display()))
    })
    .await
    .map_err(|e| format!("load liabilities snapshot join: {e}"))??;
    if snap.block_id != block_id {
        return Err(format!(
            "liabilities snapshot file names block {} but holds {}",
            block_id, snap.block_id
        ));
    }
    let snap = Arc::new(snap);
    install(dir, snap.clone());
    Ok(snap)
}

/// Champs du pointeur de snapshot de réserves (écrit par
/// `perform_reserve_snapshot`) que lit la preuve de passif. Un pointeur
/// d'avant 0.39.0 n'a pas de `liabilities`.
#[derive(Deserialize)]
struct LiabilityAnchor {
    block_id: String,
    #[serde(default)]
    computed_at_ms: u64,
    #[serde(default)]
    liabilities: Option<LiabilityCommitment>,
}

/// Pointeur du dernier snapshot de réserves qui porte un engagement de
/// passif : `(block_id, computed_at_ms, engagement)`.
fn latest_anchor(state: &AppState) -> Result<(String, u64, LiabilityCommitment), ApiError> {
    let not_found = || ApiError::NotFound {
        kind: "liabilities snapshot",
        id: state.ledger_id.clone(),
    };
    let raw = state
        .store
        .latest_reserve_snapshot()
        .map_err(|e| ApiError::StorageError {
            reason: format!("latest_reserve_snapshot: {e}"),
        })?
        .ok_or_else(not_found)?;
    let anchor: LiabilityAnchor = serde_json::from_str(&raw).map_err(|e| ApiError::Internal {
        reason: format!("corrupt reserve snapshot pointer: {e}"),
    })?;
    let commitment = anchor.liabilities.ok_or_else(not_found)?;
    Ok((anchor.block_id, anchor.computed_at_ms, commitment))
}

/// `GET /v1/liabilities/latest` — empreinte du dernier engagement de passif
/// ancré.
///
/// Toujours publique, y compris sous `closed_loop` : c'est ce que chaque
/// détenteur compare à l'engagement de sa preuve
/// (`pms-liabilities-verify proof --latest`). Ne révèle **aucune** donnée du
/// ledger : ni total, ni nombre de détenteurs, ni identifiant d'actif —
/// seulement le bloc, l'heure et `commitment_id` (SHA-256 du message signé,
/// [`LiabilityCommitment::id`]). L'engagement complet n'est servi qu'avec une
/// preuve, à son propriétaire.
pub async fn get_latest_liabilities(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let (block_id, computed_at_ms, commitment) = latest_anchor(&state)?;
    Ok(Json(json!({
        "block_id": block_id,
        "computed_at_ms": computed_at_ms,
        "version": commitment.version,
        "commitment_id": commitment.id(),
    })))
}

/// `GET /v1/wallet/{address}/liabilities/proof` — preuves d'inclusion de
/// `{address}` dans le dernier snapshot, une par actif détenu.
///
/// `proofs` est vide si l'adresse avait un solde nul partout. Sous
/// `closed_loop`, la garde A5 exige la preuve du propriétaire de
/// `{address}` (ou une clé `ledger_read`).
pub async fn get_liability_proof(
    State(state): State<AppState>,
    Path(address): Path<String>,
) -> Result<Json<ProofBundle>, ApiError> {
    let (block_id, _, commitment) = latest_anchor(&state)?;
    let snap = load(liabilities_dir(&state.store), block_id)
        .await
        .map_err(|reason| ApiError::Internal { reason })?;
    if snap.commitment != commitment {
        return Err(ApiError::Internal {
            reason: "liabilities snapshot file differs from the anchored commitment".into(),
        });
    }
    let identity = pms_types::address_identity(&address);
    Ok(Json(snap.proof_bundle(&identity)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pms_wallet::SignerBackend;

    fn signed_snapshot(block_id: &str) -> LiabilitySnapshot {
        let w = pms_wallet::Wallet::from_seed(&[61u8; 32], None).unwrap();
        let mut b = pms_liabilities::LiabilityBuilder::default();
        b.add(None, "alice", rust_decimal::Decimal::new(12, 0)).unwrap();
        b.add(None, "bob", rust_decimal::Decimal::new(30, 0)).unwrap();
        let salt = [4u8; 32];
        let trees = b.finish(&salt).unwrap();
        let mut c = LiabilityCommitment::unsigned("pms-dev", "main", 1, &w.public_key_hex, &trees);
        c.signature = SignerBackend::sign(&w, &c.signing_message()).unwrap();
        LiabilitySnapshot::new(block_id.into(), salt, c, trees).unwrap()
    }

    /// Après un redémarrage, le cache est vide : la preuve se sert depuis le
    /// fichier, rechargé et revérifié ; un fichier qui ne porte pas le bloc
    /// annoncé, ou absent, est une erreur (jamais une preuve fausse).
    #[tokio::test]
    async fn a_proof_is_served_from_the_file_when_the_cache_is_cold() {
        let tmpdir = tempfile::tempdir().unwrap();
        let dir = tmpdir.path().join("ledger");
        let snap = Arc::new(signed_snapshot("b1"));
        let tmp = write_pending(dir.clone(), snap.clone()).await.unwrap();
        std::fs::rename(&tmp, snapshot_path(&dir, "b1")).unwrap();
        LATEST.lock().remove(&dir);

        let loaded = load(dir.clone(), "b1".into()).await.unwrap();
        println!("cold load b1 → {} leaves, root {}", loaded.leaf_count(), loaded.commitment.assets[0].root);
        assert_eq!(loaded.commitment, snap.commitment);
        assert_eq!(loaded.proof_bundle("alice"), snap.proof_bundle("alice"));
        assert!(LATEST.lock().get(&dir).is_some(), "now cached");

        std::fs::copy(snapshot_path(&dir, "b1"), snapshot_path(&dir, "b2")).unwrap();
        let err = load(dir.clone(), "b2".into()).await.unwrap_err();
        println!("file b2 holding block b1 → {err}");
        assert!(err.contains("names block b2 but holds b1"), "{err}");

        let err = load(dir.clone(), "b3".into()).await.unwrap_err();
        println!("missing file b3 → {err}");
        assert!(err.contains("open"), "{err}");
    }

    #[test]
    fn prune_keeps_the_newest_and_the_published_file() {
        let tmpdir = tempfile::tempdir().unwrap();
        let dir = tmpdir.path().to_path_buf();
        let mut paths = Vec::new();
        for i in 0..5 {
            let p = snapshot_path(&dir, &format!("b{i}"));
            std::fs::write(&p, b"x").unwrap();
            // mtimes strictement croissants
            let t = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000 + i);
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(t)
                .unwrap();
            paths.push(p);
        }
        std::fs::write(dir.join("unrelated.txt"), b"keep me").unwrap();
        std::fs::write(dir.join("crashed.jsonl.tmp"), b"half written").unwrap();
        // b4 est le plus récent et publié ; on garde 2 fichiers : b4 et b3.
        prune(&dir, &paths[4], 2);
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        println!("after prune(retain=2): {left:?}");
        assert_eq!(
            left,
            vec!["b3.jsonl", "b4.jsonl", "crashed.jsonl.tmp", "unrelated.txt"],
            "older snapshots are gone; a .tmp is left to recover_orphans"
        );
    }
}
