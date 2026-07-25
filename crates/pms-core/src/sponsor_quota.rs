//! Quota de transactions sponsorisées **par adresse et par 24 h** (protocole
//! 2.9 P4b, §8).
//!
//! # Le trou que ça bouche
//!
//! Le plafond journalier de la réserve (`daily_cap_pms`, P4a) borne la perte
//! TOTALE d'un émetteur sur une journée. Il ne dit rien de sa RÉPARTITION : un
//! attaquant seul peut consommer à lui tout seul l'intégralité du budget
//! quotidien et laisser les vrais utilisateurs sans service jusqu'au lendemain.
//! Le plafond transforme donc un vol de fonds en déni de service — c'est déjà
//! beaucoup, ce n'est pas assez. Le quota par adresse borne ce qu'UNE adresse
//! peut extraire, ce qui oblige un attaquant à multiplier les identités pour
//! obtenir le même effet.
//!
//! # Pourquoi en RAM, et ce que ça coûte
//!
//! Une écriture RocksDB par transaction sponsorisée et par adresse serait une
//! amplification d'écriture inacceptable dans le chemin chaud (la spec §8 le
//! tranche explicitement). Le compteur est donc en RAM, avec deux conséquences
//! assumées :
//!
//! - **Il est perdu au redémarrage.** L'exposition résiduelle reste bornée par
//!   `daily_cap_pms`, qui est durable : au pire, un redémarrage offre à un
//!   attaquant une fenêtre de quota supplémentaire, jamais plus d'argent que le
//!   plafond journalier de la réserve.
//! - **Il n'est autoritaire que sur le nœud qui persiste.** C'est correct ici
//!   parce que PMS est single-writer (`enforce_single_writer`) : le Coordinator
//!   est le seul à commiter des blocs, donc le seul à compter. Ce module NE
//!   serait PAS correct dans un consensus multi-writer, où il faudrait un
//!   compteur on-chain.
//!
//! # Fenêtre
//!
//! Fenêtre **fixe** de 24 h par (asset, adresse), pas glissante : le compteur
//! repart à zéro quand `now − window_start ≥ 24 h`. Une fenêtre glissante
//! exigerait de garder l'horodatage de chaque transaction, donc une mémoire
//! proportionnelle au trafic — exactement ce qu'on cherche à éviter. Le
//! compromis : un attaquant peut concentrer `2 × quota` transactions autour
//! d'une frontière de fenêtre. Borné, connu, et sans effet sur l'argent total
//! puisque `daily_cap_pms` reste opposable.

use dashmap::DashMap;
use std::sync::atomic::{AtomicU64, Ordering};

/// Durée de la fenêtre de quota, en millisecondes.
pub const QUOTA_WINDOW_MS: u64 = 24 * 60 * 60 * 1000;

/// Nombre d'entrées à partir duquel une purge opportuniste peut se déclencher.
///
/// En dessous, l'empreinte est négligeable et balayer la table coûterait plus
/// que ce qu'elle occupe.
const PURGE_THRESHOLD: usize = 10_000;

/// Intervalle minimum entre deux purges, en millisecondes.
///
/// La purge est **opportuniste** (déclenchée depuis le chemin chaud) plutôt
/// que portée par une tâche de fond dédiée : une tâche imposerait quatre sites
/// de câblage (`serve.rs`, `bin/main.rs`, les deux `boot_sandbox`) pour un
/// balayage de `DashMap`, et un site oublié la rendrait silencieusement inerte
/// — le piège que `CLAUDE.md` documente. Ici, la purge ne peut pas être
/// « oubliée » : elle vit là où les compteurs sont créés.
const PURGE_INTERVAL_MS: u64 = 60 * 60 * 1000;

/// Compteur par `(asset_id, identité)`.
#[derive(Debug, Default)]
pub struct SponsorQuota {
    /// `(asset_id, identity)` → `(début de fenêtre en ms, transactions comptées)`.
    counters: DashMap<(String, String), (u64, u32)>,
    /// Horodatage de la dernière purge opportuniste, en ms.
    last_purge_ms: AtomicU64,
}

impl SponsorQuota {
    /// Compteur vide.
    pub fn new() -> Self {
        Self {
            counters: DashMap::new(),
            last_purge_ms: AtomicU64::new(0),
        }
    }

    /// Purge les fenêtres expirées si la table a grossi ET qu'assez de temps
    /// s'est écoulé depuis la dernière passe.
    ///
    /// Appelée depuis le chemin chaud, donc conçue pour ne rien coûter dans le
    /// cas courant : deux comparaisons et un `load` atomique tant que le seuil
    /// n'est pas franchi.
    fn maybe_purge(&self, now_ms: u64) {
        if self.counters.len() < PURGE_THRESHOLD {
            return;
        }
        let last = self.last_purge_ms.load(Ordering::Relaxed);
        if now_ms.saturating_sub(last) < PURGE_INTERVAL_MS {
            return;
        }
        // `compare_exchange` : sous concurrence, un seul appelant balaie. Les
        // autres repartent immédiatement plutôt que de balayer en parallèle.
        if self
            .last_purge_ms
            .compare_exchange(last, now_ms, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        let removed = self.purge_expired(now_ms);
        // La jauge est aussi rafraîchie ICI, pas seulement lors d'une
        // facturation réussie : sans ça, sur un nœud dont le trafic sponsorisé
        // s'arrête, elle resterait figée sur sa dernière valeur et ne
        // redescendrait jamais après une purge — exactement ce que sa
        // documentation promet de détecter.
        crate::metrics::SPONSOR_QUOTA_ENTRIES.set(self.counters.len() as i64);
        if removed > 0 {
            tracing::debug!(
                "⛽ Quota de sponsorisation : {removed} fenêtre(s) expirée(s) purgée(s), \
                 {} compteur(s) restant(s)",
                self.counters.len()
            );
        }
    }

    /// Consomme une unité de quota pour `(asset_id, identity)`.
    ///
    /// - `limit = None` ⇒ pas de quota : rien n'est compté et rien n'est stocké.
    ///   Un émetteur qui n'a pas déclaré de quota ne paie pas la mémoire.
    /// - `limit = Some(0)` ⇒ **aucune** transaction sponsorisée n'est autorisée.
    ///   C'est cohérent avec le sens littéral du champ, et c'est le repli sûr :
    ///   un zéro accidentel ferme la réserve au lieu de l'ouvrir.
    ///
    /// Renvoie `false` si le quota est déjà atteint — l'appelant rejette alors
    /// la transaction. **Un refus n'incrémente pas** : une adresse bloquée ne
    /// prolonge pas indéfiniment sa propre fenêtre en insistant.
    pub fn try_consume(
        &self,
        asset_id: &str,
        identity: &str,
        limit: Option<u32>,
        now_ms: u64,
    ) -> bool {
        let Some(limit) = limit else {
            return true;
        };
        if limit == 0 {
            return false;
        }
        self.maybe_purge(now_ms);
        let key = (asset_id.to_string(), identity.to_string());
        let mut entry = self.counters.entry(key).or_insert((now_ms, 0));
        let (window_start, count) = *entry;
        // Fenêtre expirée (ou horloge revenue en arrière : `saturating_sub`
        // renvoie alors 0, donc on ne réinitialise pas — le repli sûr est de
        // continuer à compter, pas d'offrir un quota neuf).
        if now_ms.saturating_sub(window_start) >= QUOTA_WINDOW_MS {
            *entry = (now_ms, 1);
            return true;
        }
        if count >= limit {
            return false;
        }
        *entry = (window_start, count + 1);
        true
    }

    /// Le quota est-il DÉJÀ atteint, sans rien consommer.
    ///
    /// Existe pour que l'appelant puisse refuser AVANT d'engager une opération
    /// qui peut encore échouer pour une autre raison (réserve vide, plafond
    /// journalier). Consommer d'abord ferait qu'un échec en aval brûlerait
    /// quand même une unité de quota — une réserve vide grignoterait alors le
    /// budget quotidien d'utilisateurs parfaitement honnêtes.
    ///
    /// N'est PAS un gate : entre ce test et le `try_consume` qui suit, seul le
    /// lock par asset tenu par l'appelant garantit qu'aucune transaction
    /// concurrente ne s'est glissée.
    pub fn would_exceed(
        &self,
        asset_id: &str,
        identity: &str,
        limit: Option<u32>,
        now_ms: u64,
    ) -> bool {
        match limit {
            None => false,
            Some(0) => true,
            Some(limit) => self.used(asset_id, identity, now_ms) >= limit,
        }
    }

    /// Transactions déjà comptées pour `(asset_id, identity)` dans la fenêtre
    /// courante. Sert au diagnostic et aux tests ; jamais à une décision.
    pub fn used(&self, asset_id: &str, identity: &str, now_ms: u64) -> u32 {
        match self
            .counters
            .get(&(asset_id.to_string(), identity.to_string()))
        {
            Some(e) => {
                let (window_start, count) = *e;
                if now_ms.saturating_sub(window_start) >= QUOTA_WINDOW_MS {
                    0
                } else {
                    count
                }
            }
            None => 0,
        }
    }

    /// Purge les entrées dont la fenêtre est expirée.
    ///
    /// Sans ça, la table croît avec le nombre d'adresses jamais revues — un
    /// attaquant pourrait la faire enfler en générant des adresses jetables.
    /// Renvoie le nombre d'entrées retirées.
    pub fn purge_expired(&self, now_ms: u64) -> usize {
        let before = self.counters.len();
        self.counters
            .retain(|_k, (window_start, _)| now_ms.saturating_sub(*window_start) < QUOTA_WINDOW_MS);
        before - self.counters.len()
    }

    /// Nombre de compteurs vivants (monitoring de l'empreinte mémoire).
    pub fn len(&self) -> usize {
        self.counters.len()
    }

    /// La table est-elle vide.
    pub fn is_empty(&self) -> bool {
        self.counters.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: u64 = 1_700_000_000_000;

    #[test]
    fn quota_absent_ne_compte_rien() {
        let q = SponsorQuota::new();
        for _ in 0..1000 {
            assert!(q.try_consume("edn", "alice", None, T0));
        }
        println!(
            "quota=None → 1000 tx autorisées, entrées stockées = {}",
            q.len()
        );
        assert_eq!(
            q.len(),
            0,
            "aucune mémoire consommée quand il n'y a pas de quota"
        );
    }

    #[test]
    fn quota_borne_exactement_a_la_limite() {
        let q = SponsorQuota::new();
        let allowed = (0..10)
            .filter(|_| q.try_consume("edn", "alice", Some(3), T0))
            .count();
        println!(
            "limite=3, 10 tentatives → {allowed} autorisées, compteur={}",
            q.used("edn", "alice", T0)
        );
        assert_eq!(allowed, 3, "exactement 3 transactions passent");
        assert_eq!(
            q.used("edn", "alice", T0),
            3,
            "les refus n'incrémentent pas"
        );
    }

    #[test]
    fn quota_zero_ferme_la_reserve() {
        let q = SponsorQuota::new();
        let ok = q.try_consume("edn", "alice", Some(0), T0);
        println!("limite=0 → autorisé={ok}");
        assert!(!ok, "un quota à zéro refuse tout — repli sûr");
    }

    #[test]
    fn la_fenetre_se_reinitialise_apres_24h() {
        let q = SponsorQuota::new();
        assert!(q.try_consume("edn", "alice", Some(1), T0));
        assert!(!q.try_consume("edn", "alice", Some(1), T0 + 1000));
        let after = q.try_consume("edn", "alice", Some(1), T0 + QUOTA_WINDOW_MS);
        println!(
            "après 24 h → autorisé={after}, compteur={}",
            q.used("edn", "alice", T0 + QUOTA_WINDOW_MS)
        );
        assert!(after, "la fenêtre repart à zéro à 24 h pile");
        assert_eq!(q.used("edn", "alice", T0 + QUOTA_WINDOW_MS), 1);
    }

    #[test]
    fn les_compteurs_sont_cloisonnes_par_asset_et_par_adresse() {
        let q = SponsorQuota::new();
        assert!(q.try_consume("edn", "alice", Some(1), T0));
        // Même adresse, autre asset : quota indépendant.
        assert!(q.try_consume("vistok", "alice", Some(1), T0));
        // Même asset, autre adresse : quota indépendant.
        assert!(q.try_consume("edn", "bob", Some(1), T0));
        // Mais alice sur edn est bien épuisée.
        let alice_again = q.try_consume("edn", "alice", Some(1), T0);
        println!(
            "cloisonnement : alice/edn épuisée={}, entrées={}",
            !alice_again,
            q.len()
        );
        assert!(!alice_again);
        assert_eq!(q.len(), 3, "trois compteurs distincts");
    }

    #[test]
    fn la_purge_retire_les_fenetres_expirees_et_garde_les_vivantes() {
        let q = SponsorQuota::new();
        q.try_consume("edn", "vieux", Some(5), T0);
        q.try_consume("edn", "recent", Some(5), T0 + QUOTA_WINDOW_MS);
        let removed = q.purge_expired(T0 + QUOTA_WINDOW_MS + 1);
        println!(
            "purge à T0+24h+1ms → {removed} retirée(s), {} restante(s)",
            q.len()
        );
        assert_eq!(removed, 1, "seule la fenêtre expirée part");
        assert_eq!(q.len(), 1);
        assert_eq!(
            q.used("edn", "recent", T0 + QUOTA_WINDOW_MS + 1),
            1,
            "le compteur vivant est intact"
        );
    }

    #[test]
    fn la_purge_opportuniste_se_declenche_au_dela_du_seuil() {
        let q = SponsorQuota::new();
        // Remplit au-delà du seuil avec des fenêtres qui expireront.
        for i in 0..PURGE_THRESHOLD + 1 {
            q.try_consume("edn", &format!("jetable{i}"), Some(5), T0);
        }
        let before = q.len();
        // Une transaction 25 h plus tard : le seuil est franchi ET l'intervalle
        // écoulé, donc la purge balaie les fenêtres mortes au passage.
        q.try_consume("edn", "vivant", Some(5), T0 + QUOTA_WINDOW_MS + 1000);
        println!(
            "avant purge={before}, après={} (seuil={PURGE_THRESHOLD})",
            q.len()
        );
        assert!(
            before > PURGE_THRESHOLD,
            "le seuil doit être dépassé pour armer la purge"
        );
        assert_eq!(q.len(), 1, "seul le compteur vivant survit");
    }

    #[test]
    fn sous_le_seuil_aucune_purge_ne_se_declenche() {
        let q = SponsorQuota::new();
        q.try_consume("edn", "alice", Some(5), T0);
        // Bien après l'expiration, mais la table est minuscule : on ne balaie
        // pas — l'entrée morte reste, et c'est le comportement voulu (elle sera
        // écrasée à la prochaine transaction d'alice).
        q.try_consume("edn", "bob", Some(5), T0 + QUOTA_WINDOW_MS * 2);
        println!("sous le seuil → {} entrée(s) conservée(s)", q.len());
        assert_eq!(q.len(), 2, "pas de balayage sous le seuil");
    }

    #[test]
    fn would_exceed_ne_consomme_rien() {
        let q = SponsorQuota::new();
        // Mille interrogations ne doivent pas entamer le quota : c'est tout
        // l'objet de la méthode — un refus en aval ne coûte rien à personne.
        for _ in 0..1000 {
            assert!(!q.would_exceed("edn", "alice", Some(1), T0));
        }
        println!(
            "après 1000 would_exceed → compteur={}",
            q.used("edn", "alice", T0)
        );
        assert_eq!(q.used("edn", "alice", T0), 0, "aucune consommation");
        assert!(q.try_consume("edn", "alice", Some(1), T0));
        assert!(
            q.would_exceed("edn", "alice", Some(1), T0),
            "épuisé après consommation réelle"
        );
        // Cohérent avec try_consume sur les cas limites.
        assert!(
            !q.would_exceed("edn", "bob", None, T0),
            "pas de quota → jamais dépassé"
        );
        assert!(
            q.would_exceed("edn", "bob", Some(0), T0),
            "quota zéro → toujours dépassé"
        );
    }

    #[test]
    fn une_horloge_qui_recule_ne_reinitialise_pas_le_quota() {
        let q = SponsorQuota::new();
        assert!(q.try_consume("edn", "alice", Some(1), T0));
        // NTP recule l'horloge d'une heure : `saturating_sub` donne 0, donc la
        // fenêtre n'est PAS considérée expirée.
        let ok = q.try_consume("edn", "alice", Some(1), T0 - 3_600_000);
        println!("horloge reculée d'1 h → autorisé={ok}");
        assert!(!ok, "reculer l'horloge n'offre pas un quota neuf");
    }
}
