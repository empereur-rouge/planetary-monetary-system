//! Limites de transfert gouvernées (0.35.0 phase A6).
//!
//! Trois limites, chacune facultative, toutes **par adresse** (par identité
//! d'adresse, les formes hex et bech32m d'une même clé comptant pour une) :
//!
//! - **plafond par transfert**, par actif : ce qu'une adresse peut faire sortir
//!   d'elle-même en une transaction ([`TransferLimits::max_native_per_transfer`],
//!   [`TransferLimits::max_asset_per_transfer`]) ;
//! - **nombre de transferts par jour** ([`TransferLimits::max_transfers_per_day`]) ;
//! - **délai d'une adresse neuve** ([`TransferLimits::new_address_cooldown_days`]) :
//!   une adresse créditée pour la première fois le jour `D` ne peut rien envoyer
//!   avant le jour `D + délai`.
//!
//! # Où vit l'état
//!
//! Les valeurs sont un champ gouverné de [`crate::RuntimeConfig`], changé
//! uniquement par `ConfigUpdate::SetTransferLimits` (palier `Policy`). Baisser
//! une limite, en poser une, retirer une exemption = resserrage, instantané ;
//! relever ou retirer une limite, ajouter une exemption = desserrage, 15 jours de
//! préavis public. Le TOML (`[launch.limits]`) ne fait que déclarer l'attendu et
//! amorcer les valeurs au premier démarrage (cf. [`limits_adoption`]).
//!
//! # Le jour est celui du DAG, pas celui de l'horloge du nœud
//!
//! Un bloc ne porte pas d'horodatage signé. Si le « jour » d'un transfert était
//! lu sur l'horloge du nœud qui valide, un suiveur qui rattrape trois jours
//! d'historique en une minute compterait tous ces transferts sur le même jour et
//! rejetterait des blocs que le Coordinator a acceptés. Le jour est donc **écrit
//! dans le DAG** par le Coordinator (`PlainPayload::ChainDay`), strictement
//! croissant et jamais en avance de plus de [`CHAIN_DAY_CLOCK_TOLERANCE_MS`] sur
//! l'horloge du validateur : rejouer l'historique plus tard donne le même jour à
//! chaque transfert, et personne ne peut faire avancer le jour plus vite que le
//! temps réel. Sans nouveau `ChainDay`, le jour ne change pas et les compteurs
//! s'accumulent : la limite devient plus stricte, jamais plus lâche.
//!
//! # Ce que la limite ne dit pas
//!
//! Elle est **par adresse, pas par personne** : une personne qui ouvre dix
//! adresses dispose de dix quotas. Le délai d'adresse neuve rend ce
//! contournement lent (chaque adresse doit être créditée puis attendre), il ne
//! le rend pas impossible.

use crate::governance_policy::Direction;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Durée d'un jour du DAG, en millisecondes (jour UTC).
pub const DAY_MS: u64 = 86_400_000;

/// Avance maximale d'un `ChainDay` sur l'horloge du validateur : un jour
/// déclaré ne peut commencer plus de 5 minutes dans le futur local (bord de
/// minuit, horloges légèrement décalées). La MÊME tolérance que les périodes
/// d'émission ([`crate::EPOCH_CLOCK_TOLERANCE_MS`]) : une seule borne d'horloge
/// entre le Coordinator et un validateur.
pub const CHAIN_DAY_CLOCK_TOLERANCE_MS: u64 = crate::EPOCH_CLOCK_TOLERANCE_MS;

/// Jour UTC (nombre de jours depuis l'époque Unix) de l'instant `ms`.
///
/// ```
/// use pms_config::utc_day;
/// assert_eq!(utc_day(0), 0);
/// assert_eq!(utc_day(86_399_999), 0);
/// assert_eq!(utc_day(86_400_000), 1);
/// ```
pub fn utc_day(ms: u64) -> u64 {
    ms / DAY_MS
}

/// Dernier jour qu'un `ChainDay` peut déclarer quand l'horloge du validateur
/// indique `now_ms` (cf. [`CHAIN_DAY_CLOCK_TOLERANCE_MS`]).
pub fn latest_admissible_chain_day(now_ms: u64) -> u64 {
    utc_day(now_ms.saturating_add(CHAIN_DAY_CLOCK_TOLERANCE_MS))
}

/// Limites de transfert gouvernées, portées par
/// [`crate::RuntimeConfig::transfer_limits`].
///
/// Le `Default` (toutes limites absentes, aucune exemption) est « aucune
/// limite » : le comportement historique du moteur, et celui d'une config
/// persistée avant 0.35.0 (`#[serde(default)]`). Aucun champ n'a de
/// `default = "fn"`, donc le `Default` dérivé égale le défaut serde.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TransferLimits {
    /// Plafond de PMS natif qu'une adresse peut envoyer à des tiers en UNE
    /// transaction (chaîne décimale ≥ 0). `None` = pas de plafond.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_native_per_transfer: Option<String>,
    /// Plafond par actif custom (`asset_id` → chaîne décimale ≥ 0). Un actif
    /// absent de la table n'a pas de plafond.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub max_asset_per_transfer: BTreeMap<String, String>,
    /// Nombre maximum de transferts qu'une adresse peut émettre par jour du DAG.
    /// `Some(0)` = aucun transfert. `None` = pas de limite.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_transfers_per_day: Option<u32>,
    /// Une adresse créditée pour la première fois le jour `D` (jour du DAG) ne
    /// peut rien envoyer avant le jour `D + n`. `None` ou `Some(0)` = pas de
    /// délai. Les adresses qui détenaient déjà des fonds quand le délai a été
    /// activé sont considérées comme anciennes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_address_cooldown_days: Option<u32>,
    /// Adresses hors du régime de limites : leurs envois ne sont pas limités,
    /// et ce qui leur est envoyé ne compte ni dans le plafond ni dans le
    /// nombre de transferts de l'expéditeur. Pour la trésorerie, les shards du
    /// Coordinator, les pools de jeu — ce que le consensus ne peut pas déduire
    /// seul. La clé Coordinator, les adresses de frais du protocole et les
    /// accepteurs inscrits sont exemptés d'office (cf. `pms-core`).
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub exempt: BTreeSet<String>,
}

impl TransferLimits {
    /// `true` si au moins une limite est posée (les exemptions seules ne
    /// limitent rien).
    pub fn is_active(&self) -> bool {
        self.max_native_per_transfer.is_some()
            || !self.max_asset_per_transfer.is_empty()
            || self.max_transfers_per_day.is_some()
            || self.cooldown_days() > 0
    }

    /// `true` si aucune limite ni exemption n'est posée (valeur par défaut).
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }

    /// Délai d'adresse neuve effectif, en jours (0 = aucun).
    pub fn cooldown_days(&self) -> u32 {
        self.new_address_cooldown_days.unwrap_or(0)
    }

    /// `true` si une limite dépend du jour du DAG (compte journalier ou délai
    /// d'adresse neuve) : le Coordinator doit alors écrire les `ChainDay`.
    pub fn needs_chain_day(&self) -> bool {
        self.max_transfers_per_day.is_some() || self.cooldown_days() > 0
    }

    /// Plafond par transfert de l'actif `asset_id` (`None` = PMS natif), lu en
    /// décimal. `None` = pas de plafond.
    ///
    /// Fail-closed : une valeur stockée illisible vaut un plafond NUL (plus
    /// aucun envoi de cet actif) plutôt qu'une absence de plafond. Le format
    /// est validé à l'écriture ([`Self::validate`]), donc ce cas suppose une
    /// config corrompue.
    pub fn cap_for(&self, asset_id: Option<&str>) -> Option<Decimal> {
        let raw = match asset_id {
            None => self.max_native_per_transfer.as_deref()?,
            Some(a) => self.max_asset_per_transfer.get(a)?.as_str(),
        };
        Some(parse_amount(raw).unwrap_or(Decimal::ZERO))
    }

    /// Vérifie le format : montants décimaux ≥ 0, clés et adresses non vides.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(raw) = &self.max_native_per_transfer {
            parse_amount(raw)
                .ok_or_else(|| format!("max_native_per_transfer must be a decimal >= 0, got {raw:?}"))?;
        }
        for (asset, raw) in &self.max_asset_per_transfer {
            if asset.trim().is_empty() {
                return Err("max_asset_per_transfer: empty asset_id".into());
            }
            parse_amount(raw).ok_or_else(|| {
                format!("max_asset_per_transfer[{asset}] must be a decimal >= 0, got {raw:?}")
            })?;
        }
        if self.exempt.iter().any(|a| a.trim().is_empty()) {
            return Err("transfer limits: empty exempt address".into());
        }
        Ok(())
    }

    /// Sens du passage de `self` (config courante) à `new` vis-à-vis du risque
    /// pour les porteurs (cf. `governance_policy`).
    ///
    /// `Tighten` si, pour TOUTE adresse, le régime `new` est au moins aussi
    /// strict que `self` :
    /// - depuis un régime sans aucune limite, toute config est un resserrage
    ///   (les adresses exemptées restent libres, les autres deviennent limitées) ;
    /// - sinon chaque limite doit être maintenue ou baissée (en poser une
    ///   nouvelle resserre, en retirer une desserre), et `new.exempt` doit être
    ///   inclus dans `self.exempt` (ajouter une exemption desserre).
    ///
    /// Un montant illisible vaut desserrage (conservateur).
    pub fn direction_to(&self, new: &TransferLimits) -> Direction {
        if !self.is_active() {
            return Direction::Tighten;
        }
        let amount_tightens = |cur: Option<&String>, next: Option<&String>| match (cur, next) {
            (_, None) => cur.is_none(),
            (None, Some(n)) => parse_amount(n).is_some(),
            (Some(c), Some(n)) => match (parse_amount(c), parse_amount(n)) {
                (Some(c), Some(n)) => n <= c,
                _ => false,
            },
        };
        let count_tightens = |cur: Option<u32>, next: Option<u32>| match (cur, next) {
            (_, None) => cur.is_none(),
            (None, Some(_)) => true,
            (Some(c), Some(n)) => n <= c,
        };
        let native = amount_tightens(
            self.max_native_per_transfer.as_ref(),
            new.max_native_per_transfer.as_ref(),
        );
        let assets = self
            .max_asset_per_transfer
            .keys()
            .chain(new.max_asset_per_transfer.keys())
            .all(|k| {
                amount_tightens(
                    self.max_asset_per_transfer.get(k),
                    new.max_asset_per_transfer.get(k),
                )
            });
        let per_day = count_tightens(self.max_transfers_per_day, new.max_transfers_per_day);
        // Un délai PLUS LONG resserre ; 0 et `None` valent « aucun délai ».
        let cooldown = new.cooldown_days() >= self.cooldown_days();
        let exempt = new.exempt.is_subset(&self.exempt);
        if native && assets && per_day && cooldown && exempt {
            Direction::Tighten
        } else {
            Direction::Loosen
        }
    }

    /// Les valeurs de limite (hors exemptions) sont-elles identiques ?
    fn same_limit_values(&self, other: &TransferLimits) -> bool {
        let normalize = |s: &String| parse_amount(s);
        self.max_native_per_transfer.as_ref().map(normalize)
            == other.max_native_per_transfer.as_ref().map(normalize)
            && self.max_asset_per_transfer.len() == other.max_asset_per_transfer.len()
            && self.max_asset_per_transfer.iter().all(|(k, v)| {
                other
                    .max_asset_per_transfer
                    .get(k)
                    .map(normalize)
                    == Some(normalize(v))
            })
            && self.max_transfers_per_day == other.max_transfers_per_day
            && self.cooldown_days() == other.cooldown_days()
    }

    /// Résumé lisible (logs, description d'un `ConfigUpdate`).
    pub fn summary(&self) -> String {
        if !self.is_active() {
            return "none".into();
        }
        let mut parts = Vec::new();
        if let Some(v) = &self.max_native_per_transfer {
            parts.push(format!("native<={v}"));
        }
        for (a, v) in &self.max_asset_per_transfer {
            parts.push(format!("{a}<={v}"));
        }
        if let Some(n) = self.max_transfers_per_day {
            parts.push(format!("{n}/day"));
        }
        if self.cooldown_days() > 0 {
            parts.push(format!("cooldown={}d", self.cooldown_days()));
        }
        if !self.exempt.is_empty() {
            parts.push(format!("{} exempt", self.exempt.len()));
        }
        parts.join(", ")
    }
}

/// Montant décimal ≥ 0, normalisé ; `None` si illisible ou négatif.
fn parse_amount(raw: &str) -> Option<Decimal> {
    Decimal::from_str_exact(raw.trim())
        .ok()
        .filter(|v| *v >= Decimal::ZERO)
        .map(|v| v.normalize())
}

/// `[launch.limits]` du TOML : les limites ATTENDUES (cf. [`TransferLimits`]).
///
/// ```toml
/// [launch.limits]
/// max_native_per_transfer = "10000"
/// max_transfers_per_day = 50
/// new_address_cooldown_days = 1
/// exempt = []
///
/// [launch.limits.max_asset_per_transfer]
/// edenite = "1000"
/// ```
///
/// Une clé inconnue fait échouer le chargement de la config (une coquille ne
/// doit pas se lire comme « pas de limite »). Type distinct de
/// [`TransferLimits`], qui reste tolérant (une config du DAG écrite par une
/// version future doit rester lisible).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchLimits {
    /// Cf. [`TransferLimits::max_native_per_transfer`].
    pub max_native_per_transfer: Option<String>,
    /// Cf. [`TransferLimits::max_asset_per_transfer`].
    #[serde(default)]
    pub max_asset_per_transfer: BTreeMap<String, String>,
    /// Cf. [`TransferLimits::max_transfers_per_day`].
    pub max_transfers_per_day: Option<u32>,
    /// Cf. [`TransferLimits::new_address_cooldown_days`].
    pub new_address_cooldown_days: Option<u32>,
    /// Cf. [`TransferLimits::exempt`]. Au premier amorçage, le Coordinator y
    /// ajoute ses propres adresses (trésorerie, shards).
    #[serde(default)]
    pub exempt: Vec<String>,
}

impl LaunchLimits {
    /// Les limites déclarées, validées.
    pub fn to_limits(&self) -> Result<TransferLimits, String> {
        let limits = TransferLimits {
            max_native_per_transfer: self.max_native_per_transfer.clone(),
            max_asset_per_transfer: self.max_asset_per_transfer.clone(),
            max_transfers_per_day: self.max_transfers_per_day,
            new_address_cooldown_days: self.new_address_cooldown_days,
            exempt: self.exempt.iter().map(|a| a.trim().to_string()).collect(),
        };
        limits
            .validate()
            .map_err(|e| format!("[launch.limits] {e}"))?;
        Ok(limits)
    }
}

/// Ce que le démarrage doit faire des limites que le TOML déclare (`want`),
/// face à celles du DAG (`have`). Partagé par la vérification de démarrage et
/// par l'adoption (`pms-server`), pour qu'ils ne divergent pas.
///
/// Le TOML **amorce**, il ne gouverne pas :
/// - `Ok(Some(want))` : le DAG n'a jamais reçu de limite ni d'exemption
///   ([`TransferLimits::is_unset`]) — premier démarrage. Depuis « aucune
///   limite », c'est un resserrage : instantané (proposition + enact au
///   démarrage) ; le Coordinator y ajoute ses propres adresses ;
/// - `Ok(None)` : conforme — mêmes valeurs, et chaque exemption déclarée figure
///   au DAG (qui peut en avoir plus : celles que le Coordinator y a ajoutées) ;
/// - `Err` : le DAG a des limites qui diffèrent du TOML, dans un sens ou dans
///   l'autre. Elles ont été changées par la gouvernance (ou le TOML a été
///   édité) : on refuse de démarrer plutôt que de laisser un fichier annuler
///   silencieusement une décision de gouvernance. Changer les limites passe par
///   `/admin/config` ; le TOML doit ensuite être aligné sur le DAG.
pub fn limits_adoption(
    want: &TransferLimits,
    have: &TransferLimits,
) -> Result<Option<TransferLimits>, String> {
    if have.is_unset() {
        return Ok((!want.is_unset()).then(|| want.clone()));
    }
    if want.same_limit_values(have) && want.exempt.is_subset(&have.exempt) {
        return Ok(None);
    }
    let direction = match have.direction_to(&TransferLimits {
        exempt: have.exempt.clone(),
        ..want.clone()
    }) {
        Direction::Tighten if want.exempt.is_subset(&have.exempt) => "is stricter than",
        _ => "would loosen",
    };
    Err(format!(
        "[launch.limits] ({}) {direction} the transfer limits recorded in the DAG ({}): \
         transfer limits change through governance (POST /admin/config — a loosening \
         needs a Policy proposal, 15 days of notice), then [launch.limits] must be \
         updated to match the DAG",
        want.summary(),
        have.summary()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits(native: Option<&str>, per_day: Option<u32>, cooldown: Option<u32>) -> TransferLimits {
        TransferLimits {
            max_native_per_transfer: native.map(str::to_string),
            max_transfers_per_day: per_day,
            new_address_cooldown_days: cooldown,
            ..TransferLimits::default()
        }
    }

    #[test]
    fn default_is_no_limit_and_round_trips() {
        let d = TransferLimits::default();
        assert!(!d.is_active());
        assert!(d.is_unset());
        assert!(!d.needs_chain_day());
        assert_eq!(d.cap_for(None), None);
        // Config persistée avant 0.35.0 : champ absent.
        let from_empty: TransferLimits = serde_json::from_str("{}").unwrap();
        assert_eq!(from_empty, d);
        // Défaut sérialisé = objet vide (le JSON des configs existantes ne bouge pas).
        assert_eq!(serde_json::to_string(&d).unwrap(), "{}");
        let l = limits(Some("100"), Some(5), Some(1));
        let json = serde_json::to_string(&l).unwrap();
        println!("limits json = {json}");
        assert_eq!(serde_json::from_str::<TransferLimits>(&json).unwrap(), l);
    }

    #[test]
    fn cap_for_reads_native_and_assets_and_fails_closed() {
        let mut l = limits(Some("100.50"), None, None);
        l.max_asset_per_transfer.insert("edenite".into(), "7".into());
        assert_eq!(l.cap_for(None), Some(Decimal::new(10050, 2)));
        assert_eq!(l.cap_for(Some("edenite")), Some(Decimal::from(7)));
        assert_eq!(l.cap_for(Some("other")), None);
        l.max_native_per_transfer = Some("garbage".into());
        println!("unreadable native cap → {:?}", l.cap_for(None));
        assert_eq!(l.cap_for(None), Some(Decimal::ZERO), "unreadable cap fails closed");
    }

    #[test]
    fn validate_rejects_bad_amounts_and_empty_entries() {
        assert!(limits(Some("0"), Some(0), Some(0)).validate().is_ok());
        let e = limits(Some("-1"), None, None).validate().unwrap_err();
        println!("negative cap → {e}");
        assert!(e.contains("max_native_per_transfer"));
        let mut l = TransferLimits::default();
        l.max_asset_per_transfer.insert("edn".into(), "x".into());
        assert!(l.validate().unwrap_err().contains("max_asset_per_transfer[edn]"));
        let mut l = TransferLimits::default();
        l.exempt.insert("  ".into());
        assert!(l.validate().is_err());
    }

    #[test]
    fn direction_follows_tighten_now_loosen_later() {
        let none = TransferLimits::default();
        let base = limits(Some("100"), Some(10), Some(1));
        // Depuis « aucune limite », tout est un resserrage — exemptions comprises.
        let mut with_exempt = base.clone();
        with_exempt.exempt.insert("treasury".into());
        assert_eq!(none.direction_to(&with_exempt), Direction::Tighten);
        // Baisser chaque limite resserre.
        assert_eq!(
            base.direction_to(&limits(Some("50"), Some(5), Some(2))),
            Direction::Tighten
        );
        assert_eq!(base.direction_to(&base), Direction::Tighten, "no change");
        // Relever, retirer, raccourcir le délai : desserrages.
        for (label, next) in [
            ("raise cap", limits(Some("101"), Some(10), Some(1))),
            ("remove cap", limits(None, Some(10), Some(1))),
            ("raise per-day", limits(Some("100"), Some(11), Some(1))),
            ("remove per-day", limits(Some("100"), None, Some(1))),
            ("shorter cooldown", limits(Some("100"), Some(10), Some(0))),
            ("everything off", TransferLimits::default()),
        ] {
            println!("{label} → {:?}", base.direction_to(&next));
            assert_eq!(base.direction_to(&next), Direction::Loosen, "{label}");
        }
        // Exemptions : en retirer resserre, en ajouter desserre.
        assert_eq!(with_exempt.direction_to(&base), Direction::Tighten);
        assert_eq!(base.direction_to(&with_exempt), Direction::Loosen);
        // Actifs : poser un plafond resserre, le retirer desserre.
        let mut capped = base.clone();
        capped.max_asset_per_transfer.insert("edenite".into(), "5".into());
        assert_eq!(base.direction_to(&capped), Direction::Tighten);
        assert_eq!(capped.direction_to(&base), Direction::Loosen);
        // Comparaison décimale, pas textuelle.
        assert_eq!(
            limits(Some("100"), None, None).direction_to(&limits(Some("100.00"), None, None)),
            Direction::Tighten
        );
        assert_eq!(
            limits(Some("100"), None, None).direction_to(&limits(Some("99.99"), None, None)),
            Direction::Tighten
        );
    }

    #[test]
    fn adoption_seeds_once_then_requires_equality() {
        let none = TransferLimits::default();
        let mut want = limits(Some("100"), Some(10), Some(1));
        want.exempt.insert("treasury".into());
        // 1. DAG vierge : on amorce tel quel ; un TOML vide n'amorce rien.
        assert_eq!(limits_adoption(&want, &none), Ok(Some(want.clone())));
        assert_eq!(limits_adoption(&none, &none), Ok(None));
        // 2. DAG conforme, avec des exemptions EN PLUS (ajoutées par le Coordinator).
        let mut have = want.clone();
        have.exempt.insert("coordinator-shard-0".into());
        assert_eq!(limits_adoption(&want, &have), Ok(None));
        let mut want_alt = want.clone();
        want_alt.max_native_per_transfer = Some("100.0".into());
        assert_eq!(limits_adoption(&want_alt, &have), Ok(None), "same value, other spelling");
        // 3. TOML plus strict : refus aussi — le fichier ne gouverne pas (une
        //    gouvernance qui a relevé la limite ne doit pas être annulée au redémarrage).
        let mut tighter = want.clone();
        tighter.max_transfers_per_day = Some(5);
        let e = limits_adoption(&tighter, &have).unwrap_err();
        println!("stricter TOML → {e}");
        assert!(e.contains("is stricter than") && e.contains("POST /admin/config"));
        // 4. TOML plus lâche : refus.
        let mut looser = want.clone();
        looser.max_transfers_per_day = Some(20);
        let e = limits_adoption(&looser, &have).unwrap_err();
        println!("looser TOML → {e}");
        assert!(e.contains("would loosen"));
        // 5. Exemption nouvelle : refus.
        let mut more_exempt = want.clone();
        more_exempt.exempt.insert("friend".into());
        assert!(limits_adoption(&more_exempt, &have).unwrap_err().contains("would loosen"));
        // 6. DAG dont la gouvernance a retiré les limites mais gardé des
        //    exemptions : pas vierge, donc pas de ré-amorçage silencieux.
        let mut cleared = TransferLimits::default();
        cleared.exempt.insert("treasury".into());
        assert!(limits_adoption(&want, &cleared).is_err());
    }

    #[test]
    fn launch_limits_toml_parses_and_rejects_typos() {
        #[derive(Deserialize)]
        struct T {
            limits: LaunchLimits,
        }
        let t: T = toml::from_str(
            "[limits]\nmax_native_per_transfer = \"10000\"\nmax_transfers_per_day = 50\n\
             new_address_cooldown_days = 1\nexempt = [\" treasury \"]\n\
             [limits.max_asset_per_transfer]\nedenite = \"1000\"\n",
        )
        .unwrap();
        let l = t.limits.to_limits().unwrap();
        println!("[launch.limits] → {}", l.summary());
        assert_eq!(l.max_native_per_transfer.as_deref(), Some("10000"));
        assert_eq!(l.max_asset_per_transfer.get("edenite").map(String::as_str), Some("1000"));
        assert_eq!(l.max_transfers_per_day, Some(50));
        assert_eq!(l.new_address_cooldown_days, Some(1));
        assert!(l.exempt.contains("treasury"), "exempt entries are trimmed");
        let typo = toml::from_str::<T>("[limits]\nmax_transfer_per_day = 5\n");
        println!("typo → {:?}", typo.as_ref().err().map(|e| e.to_string()));
        assert!(typo.is_err(), "a typo must fail the config load");
        let bad = T {
            limits: LaunchLimits {
                max_native_per_transfer: Some("-5".into()),
                ..LaunchLimits::default()
            },
        };
        assert!(bad.limits.to_limits().unwrap_err().starts_with("[launch.limits]"));
    }

    #[test]
    fn chain_day_clock_bounds() {
        let midnight = 20_000 * DAY_MS;
        assert_eq!(utc_day(midnight - 1), 19_999);
        assert_eq!(latest_admissible_chain_day(midnight - 1), 20_000, "5 min of slack at midnight");
        assert_eq!(latest_admissible_chain_day(midnight - CHAIN_DAY_CLOCK_TOLERANCE_MS - 1), 19_999);
    }
}
