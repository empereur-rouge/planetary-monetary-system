//! Profil de lancement et interrupteurs de fonctionnalités (0.35.0 phase A2).
//!
//! Le **profil de lancement** dit ce que la monnaie a le droit de faire sur ce
//! réseau. Le profil `closed_loop` interdit tout ce qui ferait sortir la monnaie
//! de la boucle : entrée contre de l'argent réel, prix de marché, rémunération
//! de la détention, votes contraignants ou pondérés par les avoirs.
//!
//! # Où vit l'état
//!
//! Le profil et les interrupteurs sont des champs **gouvernés** de
//! [`crate::RuntimeConfig`], écrits par des blocs DAG
//! (`ConfigUpdate::SetLaunchProfile` / `ConfigUpdate::SetFeature`) — jamais par
//! le TOML. Le TOML (`[launch]`, `[features]`, cf. [`LaunchSettings`]) ne fait
//! que **déclarer l'attendu** : le moteur refuse de démarrer si le DAG diverge.
//!
//! # Ce que la gouvernance ne peut PAS changer
//!
//! La liste des interrupteurs interdits par `closed_loop`
//! ([`Feature::forbidden_by_closed_loop`]) est une **constante du code**. Aucun
//! `ConfigUpdate` ne l'édite : pour allumer l'un d'eux, il faut d'abord QUITTER
//! le profil (palier `Constitution`, 45 jours de préavis public), puis allumer
//! l'interrupteur par une seconde proposition.
//!
//! # Asymétrie
//!
//! - entrer en `closed_loop` ou éteindre un interrupteur = resserrage ⇒ instantané ;
//! - quitter `closed_loop` ou allumer un interrupteur = desserrage ⇒ timelock plein
//!   du palier (cf. `governance_policy`).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Profil de lancement du réseau.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchProfile {
    /// Aucune restriction de profil (comportement historique du moteur).
    #[default]
    Open,
    /// Boucle fermée : les interrupteurs de [`Feature::forbidden_by_closed_loop`]
    /// sont éteints et ne peuvent pas être rallumés tant que le profil tient.
    ClosedLoop,
}

impl LaunchProfile {
    /// Nom stable (celui du TOML et du JSON).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::ClosedLoop => "closed_loop",
        }
    }
}

/// Une fonctionnalité derrière un interrupteur gouverné.
///
/// Ajouter une variante oblige le compilateur à la traiter dans les `match`
/// exhaustifs (`as_str`, [`Feature::forbidden_by_closed_loop`],
/// [`FeatureSet::get`] / [`FeatureSet::set`], donc un champ de [`FeatureSet`]).
/// [`Feature::ALL`] est une liste écrite à la main : le test
/// `all_lists_exactly_the_feature_set_fields` la lie aux champs de `FeatureSet`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    /// Émission de PMS contre une preuve de paiement en monnaie réelle
    /// (`POST /admin/onramp`, « voie A »).
    FiatOnramp,
    /// `MarketSettle` vendant un actif **fongible** contre une autre monnaie :
    /// fait apparaître un prix entre deux monnaies.
    FungibleMarket,
    /// Pools de liquidité à formule (AMM) — prix flottant (phase B2).
    MarketPools,
    /// Récompense pour détenir ou bloquer des avoirs (phase B3).
    HolderRewards,
    /// Votes dont le résultat s'impose à l'opérateur.
    BindingVotes,
    /// Votes pondérés par les avoirs détenus.
    WeightedVotes,
    /// Règlements de jeu par lots signés par un service de jeu (phase B1).
    GameSettlement,
}

impl Feature {
    /// Toutes les fonctionnalités, dans l'ordre d'affichage.
    pub const ALL: [Feature; 7] = [
        Feature::FiatOnramp,
        Feature::FungibleMarket,
        Feature::MarketPools,
        Feature::HolderRewards,
        Feature::BindingVotes,
        Feature::WeightedVotes,
        Feature::GameSettlement,
    ];

    /// Nom stable (celui du TOML et du JSON).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FiatOnramp => "fiat_onramp",
            Self::FungibleMarket => "fungible_market",
            Self::MarketPools => "market_pools",
            Self::HolderRewards => "holder_rewards",
            Self::BindingVotes => "binding_votes",
            Self::WeightedVotes => "weighted_votes",
            Self::GameSettlement => "game_settlement",
        }
    }

    /// `true` si le profil `closed_loop` interdit d'allumer cette fonctionnalité.
    ///
    /// Constante du code, non gouvernable (cf. doc du module).
    pub fn forbidden_by_closed_loop(self) -> bool {
        match self {
            Self::FiatOnramp
            | Self::FungibleMarket
            | Self::MarketPools
            | Self::HolderRewards
            | Self::BindingVotes
            | Self::WeightedVotes => true,
            // Les règlements de jeu restent dans la boucle : la monnaie va d'un
            // pool budgété vers des porteurs, sans entrée ni sortie de valeur.
            Self::GameSettlement => false,
        }
    }

    /// Palier de gouvernance minimum pour basculer cet interrupteur.
    ///
    /// Tout ce que `closed_loop` interdit touche à la nature de la monnaie
    /// (argent réel, prix, rémunération, pouvoir de vote) : `Constitution`,
    /// 45 jours. Les règlements de jeu sont une voie de distribution : `Policy`.
    pub fn governance_tier(self) -> crate::GovernanceTier {
        if self.forbidden_by_closed_loop() {
            crate::GovernanceTier::Constitution
        } else {
            crate::GovernanceTier::Policy
        }
    }
}

/// État des interrupteurs, porté par [`crate::RuntimeConfig::features`].
///
/// # Valeurs par défaut
///
/// Elles conservent le comportement du moteur **en profil `open`** :
/// `fiat_onramp` et `fungible_market` existent déjà et restent allumés ; ce qui
/// n'est pas encore construit (pools, récompenses, votes, règlements de jeu)
/// démarre éteint. Entrer en `closed_loop` éteint d'office les interrupteurs
/// interdits (cf. `RuntimeConfig::apply_update`).
///
/// `#[serde(default)]` au niveau du type réutilise ce `Default` manuel pour tout
/// champ absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FeatureSet {
    /// Cf. [`Feature::FiatOnramp`].
    pub fiat_onramp: bool,
    /// Cf. [`Feature::FungibleMarket`].
    pub fungible_market: bool,
    /// Cf. [`Feature::MarketPools`].
    pub market_pools: bool,
    /// Cf. [`Feature::HolderRewards`].
    pub holder_rewards: bool,
    /// Cf. [`Feature::BindingVotes`].
    pub binding_votes: bool,
    /// Cf. [`Feature::WeightedVotes`].
    pub weighted_votes: bool,
    /// Cf. [`Feature::GameSettlement`].
    pub game_settlement: bool,
}

impl Default for FeatureSet {
    fn default() -> Self {
        Self {
            fiat_onramp: true,
            fungible_market: true,
            market_pools: false,
            holder_rewards: false,
            binding_votes: false,
            weighted_votes: false,
            game_settlement: false,
        }
    }
}

impl FeatureSet {
    /// État de l'interrupteur `feature`.
    pub fn get(&self, feature: Feature) -> bool {
        match feature {
            Feature::FiatOnramp => self.fiat_onramp,
            Feature::FungibleMarket => self.fungible_market,
            Feature::MarketPools => self.market_pools,
            Feature::HolderRewards => self.holder_rewards,
            Feature::BindingVotes => self.binding_votes,
            Feature::WeightedVotes => self.weighted_votes,
            Feature::GameSettlement => self.game_settlement,
        }
    }

    /// Pose l'interrupteur `feature`.
    pub fn set(&mut self, feature: Feature, enabled: bool) {
        let slot = match feature {
            Feature::FiatOnramp => &mut self.fiat_onramp,
            Feature::FungibleMarket => &mut self.fungible_market,
            Feature::MarketPools => &mut self.market_pools,
            Feature::HolderRewards => &mut self.holder_rewards,
            Feature::BindingVotes => &mut self.binding_votes,
            Feature::WeightedVotes => &mut self.weighted_votes,
            Feature::GameSettlement => &mut self.game_settlement,
        };
        *slot = enabled;
    }
}

/// Ce que le TOML **attend** du DAG (`[launch]` et `[features]`).
///
/// Exemple :
/// ```toml
/// [launch]
/// profile = "closed_loop"
///
/// [features]
/// game_settlement = false
/// ```
///
/// Seules les clés présentes de `[features]` sont vérifiées. Une clé inconnue,
/// dans `[launch]` comme dans `[features]`, fait échouer le chargement de la
/// config (fail-closed : une coquille comme `profil = …` ne passe pas). Le
/// `Default` dérivé (`None`) égale le défaut serde.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchSettings {
    /// Profil attendu. **Obligatoire** en mode testnet et mainnet.
    pub profile: Option<LaunchProfile>,
    /// Allocation initiale ATTENDUE d'un réseau `closed_loop` (PMS natif,
    /// chaîne décimale). À l'adoption, elle est enregistrée dans le DAG par
    /// l'entrée en boucle (`SetLaunchProfile.genesis_supply`) ; le Coordinator
    /// la minte ensuite UNE fois vers la trésorerie, et le consensus la vérifie
    /// contre la valeur du DAG, pas contre ce fichier. Absente = pas
    /// d'allocation initiale.
    pub genesis_supply: Option<String>,
    /// Limites de transfert ATTENDUES (`[launch.limits]`, 0.35.0 A6). Au
    /// premier démarrage d'un DAG sans limite, le Coordinator les écrit au DAG
    /// (resserrage, instantané) ; ensuite le DAG doit les égaler dans les deux
    /// sens (cf. [`crate::limits_adoption`]). Absente = rien n'est vérifié.
    pub limits: Option<crate::LaunchLimits>,
}

impl LaunchSettings {
    /// `[launch.limits]` validées ; `Err` si une valeur est illisible (le
    /// démarrage refuse alors).
    pub fn transfer_limits(&self) -> Result<Option<crate::TransferLimits>, String> {
        self.limits.as_ref().map(crate::LaunchLimits::to_limits).transpose()
    }

    /// `genesis_supply` lu en décimal strictement positif ; `Err` si la valeur
    /// déclarée est illisible (le démarrage refuse alors).
    pub fn genesis_supply(&self) -> Result<Option<rust_decimal::Decimal>, String> {
        match self.genesis_supply.as_deref().map(str::trim) {
            None => Ok(None),
            Some(raw) => match rust_decimal::Decimal::from_str_exact(raw) {
                Ok(v) if v > rust_decimal::Decimal::ZERO => Ok(Some(v)),
                _ => Err(format!(
                    "[launch] genesis_supply must be a positive decimal, got {raw:?}"
                )),
            },
        }
    }
}

/// État attendu des interrupteurs (`[features]` du TOML).
pub type ExpectedFeatures = BTreeMap<Feature, bool>;

/// Ce que le démarrage doit faire après comparaison TOML ↔ DAG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchBootAction {
    /// Le DAG est conforme à ce que le TOML attend.
    Conforming,
    /// Le TOML attend `closed_loop`, le DAG est encore ouvert : entrer en boucle
    /// fermée est un resserrage instantané, que le Coordinator écrit au DAG par
    /// la voie de gouvernance avant de servir. L'appelant relance ensuite la
    /// vérification, qui doit renvoyer [`LaunchBootAction::Conforming`].
    AdoptClosedLoop,
    /// Le DAG n'a encore aucune limite de transfert et `[launch.limits]` en
    /// déclare : le Coordinator les écrit par la voie de gouvernance (timelock
    /// nul, cf. [`crate::limits_adoption`]), puis relance la vérification.
    AdoptTransferLimits,
}

/// Compare ce que le TOML attend (`[launch]`, `[features]`) à l'état gouverné
/// du DAG. `Err` = le moteur doit refuser de démarrer ; le message nomme la
/// cause (et l'interrupteur, le cas échéant).
///
/// Règles :
/// 1. En mode testnet / mainnet, `[launch] profile` est obligatoire.
/// 2. TOML `closed_loop`, DAG ouvert ⇒ [`LaunchBootAction::AdoptClosedLoop`].
/// 3. TOML `open`, DAG `closed_loop` ⇒ refus : le TOML ne peut pas quitter la
///    boucle (il faut une proposition `Constitution`, 45 jours).
/// 4. DAG `closed_loop` avec un interrupteur interdit allumé ⇒ refus (défense
///    en profondeur : `apply_update` l'empêche déjà).
/// 5. Chaque clé de `[features]` doit égaler l'état du DAG.
/// 6. Sous `closed_loop`, `[launch] genesis_supply` doit égaler l'allocation
///    enregistrée dans le DAG à l'entrée.
/// 7. `[launch.limits]`, si présente : sur un DAG sans aucune limite ni
///    exemption ⇒ [`LaunchBootAction::AdoptTransferLimits`] (amorçage) ;
///    sinon elle doit égaler les limites du DAG (qui peut avoir des exemptions
///    en plus), dans les deux sens — le TOML ne défait pas la gouvernance.
pub fn check_launch_expectations(
    settings: &crate::Settings,
    dag: &crate::RuntimeConfig,
) -> Result<LaunchBootAction, String> {
    check_parts(
        &settings.network.mode,
        &settings.launch,
        &settings.features,
        dag,
    )
}

fn check_parts(
    mode: &crate::NetworkMode,
    expected: &LaunchSettings,
    expected_features: &ExpectedFeatures,
    dag: &crate::RuntimeConfig,
) -> Result<LaunchBootAction, String> {
    expected.genesis_supply()?;
    let expected_limits = expected.transfer_limits()?;
    let deployed = !matches!(mode, crate::NetworkMode::Dev);
    match (expected.profile, dag.launch_profile) {
        (None, _) if deployed => {
            return Err(format!(
                "[launch] profile is required in {mode:?} mode (\"open\" or \"closed_loop\")"
            ));
        }
        (Some(LaunchProfile::ClosedLoop), LaunchProfile::Open) => {
            return Ok(LaunchBootAction::AdoptClosedLoop);
        }
        (Some(LaunchProfile::Open), LaunchProfile::ClosedLoop) => {
            return Err("[launch] profile = \"open\" but the DAG is in closed_loop: leaving \
                 it requires a Constitution governance proposal (45 days of notice), \
                 not a config edit"
                .to_string());
        }
        _ => {}
    }
    if let Some(f) = dag.closed_loop_violation() {
        return Err(format!(
            "feature '{}' is ON in the DAG while the launch profile is closed_loop",
            f.as_str()
        ));
    }
    // 6. Sous `closed_loop`, l'allocation initiale enregistrée dans le DAG doit
    // égaler celle que le TOML déclare (le TOML ne peut ni l'ajouter après
    // coup, ni la changer).
    if dag.is_closed_loop() {
        let toml = expected.genesis_supply()?;
        if toml != dag.genesis_supply_amount() {
            return Err(format!(
                "[launch] genesis_supply = {} but the DAG recorded {}",
                toml.map_or("none".to_string(), |v| v.to_string()),
                dag.genesis_supply.as_deref().unwrap_or("none")
            ));
        }
    }
    for (feature, want) in expected_features {
        let have = dag.features.get(*feature);
        if have != *want {
            return Err(format!(
                "[features] {} = {want} but the DAG has {have}",
                feature.as_str()
            ));
        }
    }
    // 7. Limites de transfert.
    if let Some(want) = &expected_limits
        && crate::limits_adoption(want, &dag.transfer_limits)?.is_some()
    {
        return Ok(LaunchBootAction::AdoptTransferLimits);
    }
    Ok(LaunchBootAction::Conforming)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_loop_forbids_exactly_the_out_of_loop_features() {
        let forbidden: Vec<&str> = Feature::ALL
            .iter()
            .filter(|f| f.forbidden_by_closed_loop())
            .map(|f| f.as_str())
            .collect();
        println!("forbidden by closed_loop = {forbidden:?}");
        assert_eq!(
            forbidden,
            vec![
                "fiat_onramp",
                "fungible_market",
                "market_pools",
                "holder_rewards",
                "binding_votes",
                "weighted_votes"
            ]
        );
        assert!(!Feature::GameSettlement.forbidden_by_closed_loop());
    }

    #[test]
    fn feature_names_round_trip_through_serde() {
        for f in Feature::ALL {
            let json = serde_json::to_string(&f).unwrap();
            assert_eq!(json, format!("\"{}\"", f.as_str()), "serde name = as_str");
            assert_eq!(serde_json::from_str::<Feature>(&json).unwrap(), f);
        }
        let p = serde_json::to_string(&LaunchProfile::ClosedLoop).unwrap();
        assert_eq!(p, "\"closed_loop\"");
    }

    #[test]
    fn missing_feature_fields_take_the_documented_defaults() {
        // Config persistée avant 0.35.0 : pas de champ du tout.
        let from_empty: FeatureSet = serde_json::from_str("{}").unwrap();
        assert_eq!(from_empty, FeatureSet::default());
        // Champ partiel : les autres gardent leur défaut, pas `false`.
        let partial: FeatureSet = serde_json::from_str(r#"{"market_pools":true}"#).unwrap();
        println!("partial = {partial:?}");
        assert!(partial.market_pools);
        assert!(partial.fiat_onramp, "fiat_onramp keeps its default (true)");
        assert!(!partial.holder_rewards);
    }

    /// `Feature::ALL` est écrit à la main ; `FeatureSet` a un champ par variante
    /// (forcé par les `match` exhaustifs de `get`/`set`). Les noms sérialisés
    /// des champs doivent donc être exactement ceux de `ALL` : une variante
    /// oubliée dans `ALL` (et donc ignorée par l'invariant du profil) échoue ici.
    #[test]
    fn all_lists_exactly_the_feature_set_fields() {
        let fields: std::collections::BTreeSet<String> =
            match serde_json::to_value(FeatureSet::default()).unwrap() {
                serde_json::Value::Object(m) => m.keys().cloned().collect(),
                other => panic!("FeatureSet must serialize as an object, got {other}"),
            };
        let all: std::collections::BTreeSet<String> =
            Feature::ALL.iter().map(|f| f.as_str().to_string()).collect();
        println!("FeatureSet fields = {fields:?}");
        assert_eq!(fields, all, "Feature::ALL must list every FeatureSet field");
    }

    #[test]
    fn get_and_set_cover_every_feature() {
        let mut fs = FeatureSet::default();
        for f in Feature::ALL {
            fs.set(f, true);
            assert!(fs.get(f), "{} set to true", f.as_str());
            fs.set(f, false);
            assert!(!fs.get(f), "{} set to false", f.as_str());
        }
    }

    #[test]
    fn boot_check_follows_the_five_rules() {
        use crate::{NetworkMode, RuntimeConfig};
        let none = ExpectedFeatures::new();
        let expect = |p| LaunchSettings {
            profile: Some(p),
            ..LaunchSettings::default()
        };
        let open_dag = RuntimeConfig::default();
        let closed_dag = RuntimeConfig {
            launch_profile: LaunchProfile::ClosedLoop,
            features: FeatureSet {
                fiat_onramp: false,
                fungible_market: false,
                ..FeatureSet::default()
            },
            ..RuntimeConfig::default()
        };

        // 1. profil obligatoire hors Dev, facultatif en Dev.
        let r = check_parts(&NetworkMode::Mainnet, &LaunchSettings::default(), &none, &open_dag);
        println!("mainnet without [launch] → {r:?}");
        assert!(r.unwrap_err().contains("[launch] profile is required"));
        assert_eq!(
            check_parts(&NetworkMode::Dev, &LaunchSettings::default(), &none, &open_dag),
            Ok(LaunchBootAction::Conforming)
        );
        // 2. adoption.
        assert_eq!(
            check_parts(&NetworkMode::Testnet, &expect(LaunchProfile::ClosedLoop), &none, &open_dag),
            Ok(LaunchBootAction::AdoptClosedLoop)
        );
        // 3. le TOML ne quitte pas la boucle.
        let r = check_parts(&NetworkMode::Mainnet, &expect(LaunchProfile::Open), &none, &closed_dag);
        println!("toml open vs dag closed_loop → {r:?}");
        assert!(r.unwrap_err().contains("45 days"));
        // 4. interrupteur interdit allumé (état corrompu).
        let mut corrupt = closed_dag.clone();
        corrupt.features.holder_rewards = true;
        let r = check_parts(&NetworkMode::Mainnet, &expect(LaunchProfile::ClosedLoop), &none, &corrupt);
        assert_eq!(
            r.unwrap_err(),
            "feature 'holder_rewards' is ON in the DAG while the launch profile is closed_loop"
        );
        // 5. [features] doit égaler le DAG.
        let mut want = ExpectedFeatures::new();
        want.insert(Feature::GameSettlement, true);
        let r = check_parts(&NetworkMode::Mainnet, &expect(LaunchProfile::ClosedLoop), &want, &closed_dag);
        assert_eq!(r.unwrap_err(), "[features] game_settlement = true but the DAG has false");
        assert_eq!(
            check_parts(&NetworkMode::Mainnet, &expect(LaunchProfile::ClosedLoop), &none, &closed_dag),
            Ok(LaunchBootAction::Conforming)
        );
    }

    #[test]
    fn boot_check_rule_7_transfer_limits() {
        use crate::{NetworkMode, RuntimeConfig, TransferLimits};
        let none = ExpectedFeatures::new();
        let expect = |per_day: u32| LaunchSettings {
            profile: Some(LaunchProfile::Open),
            limits: Some(crate::LaunchLimits {
                max_transfers_per_day: Some(per_day),
                ..crate::LaunchLimits::default()
            }),
            ..LaunchSettings::default()
        };
        let mut dag = RuntimeConfig::default();
        // DAG sans limite : adoption.
        let r = check_parts(&NetworkMode::Testnet, &expect(10), &none, &dag);
        println!("no limits in DAG, TOML 10/day → {r:?}");
        assert_eq!(r, Ok(LaunchBootAction::AdoptTransferLimits));
        dag.transfer_limits = TransferLimits {
            max_transfers_per_day: Some(10),
            ..TransferLimits::default()
        };
        assert_eq!(
            check_parts(&NetworkMode::Testnet, &expect(10), &none, &dag),
            Ok(LaunchBootAction::Conforming)
        );
        let r = check_parts(&NetworkMode::Testnet, &expect(5), &none, &dag);
        println!("DAG 10/day, TOML 5/day → {r:?}");
        assert!(r.unwrap_err().contains("is stricter than"), "the TOML does not govern");
        let r = check_parts(&NetworkMode::Testnet, &expect(20), &none, &dag);
        println!("DAG 10/day, TOML 20/day → {r:?}");
        assert!(r.unwrap_err().contains("would loosen"));
        // Pas de [launch.limits] : rien n'est vérifié.
        let no_limits = LaunchSettings {
            profile: Some(LaunchProfile::Open),
            ..LaunchSettings::default()
        };
        assert_eq!(
            check_parts(&NetworkMode::Testnet, &no_limits, &none, &dag),
            Ok(LaunchBootAction::Conforming)
        );
    }

    #[test]
    fn toml_launch_table_parses_and_rejects_unknown_keys() {
        #[derive(Deserialize)]
        struct T {
            #[serde(default)]
            launch: LaunchSettings,
            #[serde(default)]
            features: ExpectedFeatures,
        }
        let t: T = toml::from_str(
            "[launch]\nprofile = \"closed_loop\"\n[features]\ngame_settlement = true\n",
        )
        .unwrap();
        assert_eq!(t.launch.profile, Some(LaunchProfile::ClosedLoop));
        assert_eq!(t.features.get(&Feature::GameSettlement), Some(&true));
        let bad = toml::from_str::<T>("[features]\nfree_money = true\n");
        println!("unknown feature key → {:?}", bad.as_ref().err().map(|e| e.to_string()));
        assert!(bad.is_err(), "unknown feature key must fail the config load");
        let typo = toml::from_str::<T>("[launch]\nprofil = \"closed_loop\"\n");
        println!("typo in [launch] → {:?}", typo.as_ref().err().map(|e| e.to_string()));
        assert!(typo.is_err(), "a typo in [launch] must fail the config load, not read as None");
    }
}
