use dashmap::DashMap;
use super::ActivityResp;

#[derive(Debug, Clone, Hash, Eq, PartialEq)]
pub(super) struct ActivityCacheKey {
    pub(super) address: String,
    pub(super) filter_type: Option<String>,
    pub(super) asset_id: Option<String>,
    pub(super) limit: usize,
    pub(super) after_ts: Option<i64>,
    pub(super) after_id: Option<String>,
}

/// In-memory cache for activity responses.
/// Uses DashMap for lock-free concurrent reads with per-address invalidation.
pub struct ActivityCache {
    entries: DashMap<ActivityCacheKey, (ActivityResp, std::time::Instant)>,
    ttl: std::time::Duration,
    max_entries: usize,
}

impl ActivityCache {
    pub fn new(max_entries: usize, ttl_secs: u64) -> Self {
        Self {
            entries: DashMap::new(),
            ttl: std::time::Duration::from_secs(ttl_secs),
            max_entries,
        }
    }

    pub(super) fn get(&self, key: &ActivityCacheKey) -> Option<ActivityResp> {
        let entry = self.entries.get(key)?;
        let (resp, created) = entry.value();
        if created.elapsed() < self.ttl {
            let cloned = resp.clone();
            drop(entry);
            Some(cloned)
        } else {
            drop(entry);
            self.entries.remove(key);
            None
        }
    }

    pub(super) fn put(&self, key: ActivityCacheKey, resp: ActivityResp) {
        if self.entries.len() >= self.max_entries {
            // Phase 1: remove all TTL-expired entries (cheap, no wasted data).
            self.entries
                .retain(|_, (_, created)| created.elapsed() < self.ttl);

            // Phase 2: if still over capacity, forcefully evict entries down to
            // 70 % of max.  DashMap iteration order is arbitrary — equivalent to
            // random eviction, which is acceptable for a cache.
            if self.entries.len() >= self.max_entries {
                let target = self.max_entries * 7 / 10;
                let excess = self.entries.len().saturating_sub(target);
                let mut removed = 0;
                self.entries.retain(|_, _| {
                    if removed >= excess {
                        return true;
                    }
                    removed += 1;
                    false
                });
            }
        }
        self.entries.insert(key, (resp, std::time::Instant::now()));
    }

    /// Invalide toutes les entrées de cache d'une adresse.
    ///
    /// Comparaison **insensible à la casse** : la clé de cache vient de l'URL
    /// tandis que l'adresse d'invalidation vient du payload du bloc, et les
    /// formes hex peuvent différer de casse entre les deux. Une comparaison
    /// stricte laisserait alors l'entrée périmée en place — c'est-à-dire
    /// exactement le bug qu'on corrige, en plus discret.
    pub fn invalidate_address(&self, addr: &str) {
        self.entries
            .retain(|k, _| !k.address.eq_ignore_ascii_case(addr));
    }

    /// Vide entièrement le cache.
    ///
    /// Utilisé quand l'invalidation ciblée n'est plus fiable : si le
    /// subscriber prend du retard sur le bus, les adresses des blocs manqués
    /// sont inconnues. Recalculer est toujours préférable à servir du périmé.
    pub fn clear(&self) {
        self.entries.clear();
    }

    /// Nombre d'entrées vivantes (tests et monitoring).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Le cache est-il vide.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Boucle d'invalidation du cache d'activité, branchée sur `BlockPersisted`.
///
/// # Pourquoi elle existe
///
/// La clé de cache est `(adresse, filtres, pagination)` — elle ne porte
/// **aucune information de contenu**. Sans invalidation, la première réponse
/// calculée pour une adresse gèle son activité pendant tout le TTL (30 s), et
/// tout bloc qui touche cette adresse dans l'intervalle reste invisible bien
/// qu'il soit correctement persisté ET correctement indexé.
///
/// Ce n'est pas une hypothèse : le cas a été reproduit en sandbox sur le
/// protocole 2.9 — un `SponsorWithdraw` n'apparaissait pas dans l'activité de
/// la réserve, alors que la même requête avec un `limit` différent (donc une
/// clé de cache différente) le renvoyait immédiatement. Le bug n'a rien de
/// spécifique à la sponsorisation : il frappe le SECOND appel sur n'importe
/// quelle adresse, quel que soit le payload.
pub async fn run_cache_invalidation_loop(
    cache: std::sync::Arc<ActivityCache>,
    mut rx: tokio::sync::broadcast::Receiver<pms_event::PmsEvent>,
) {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        match rx.recv().await {
            Ok(pms_event::PmsEvent::BlockPersisted {
                involved_addresses, ..
            }) => {
                for a in &involved_addresses {
                    cache.invalidate_address(a);
                }
            }
            Ok(_) => {}
            // En retard sur le bus : on ne sait pas quelles adresses ont bougé,
            // donc on jette tout. Fail-safe assumé — un cache froid coûte des
            // lectures, un cache périmé ment.
            Err(RecvError::Lagged(n)) => {
                tracing::warn!(
                    target: "pms_activity",
                    skipped = n,
                    "invalidateur de cache d'activité en retard — flush complet"
                );
                cache.clear();
            }
            Err(RecvError::Closed) => break,
        }
    }
}

// ═══════════════════════════════════════════════════════════════════
// GET /v1/wallet/{address}/activity
// ═══════════════════════════════════════════════════════════════════

