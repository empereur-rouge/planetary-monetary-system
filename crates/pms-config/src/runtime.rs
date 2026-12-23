//! Types pour la configuration runtime modifiable via transactions signées.
//!
//! Le système Hot-Swap permet au Coordinator de modifier les paramètres réseau
//! via des blocs signés contenant `PlainPayload::ConfigUpdate`.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Un palier dans un barème de fees progressif/dégressif.
/// Les paliers sont ordonnés par `up_to` croissant. Le dernier palier a `up_to: None` (infini).
/// Le calcul est marginal : chaque palier s'applique uniquement à la portion du montant dans sa tranche.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FeeTier {
    /// Borne supérieure de ce palier (exclusive). None = pas de borne (dernier palier catch-all).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up_to: Option<String>,
    /// Ratio de fee pour les montants dans ce palier (ex: "0.03" = 3%)
    pub ratio: String,
}

/// Valide un barème de fee tiers.
/// - Au moins un tier
/// - `up_to` strictement croissants (parsés en Decimal)
/// - Dernier tier doit avoir `up_to: None` (catch-all)
/// - Tous les non-derniers doivent avoir `up_to: Some`
/// - Tous les `ratio` parsent en Decimal >= 0
pub fn validate_fee_tiers(tiers: &[FeeTier]) -> Result<(), String> {
    if tiers.is_empty() {
        return Err("Fee tiers must have at least one tier".into());
    }

    if tiers.last().unwrap().up_to.is_some() {
        return Err("Last fee tier must have up_to: None (catch-all)".into());
    }

    let mut prev_boundary = Decimal::ZERO;
    for (i, tier) in tiers.iter().enumerate() {
        let _ratio = Decimal::from_str_exact(&tier.ratio).map_err(|e| {
            format!(
                "Tier {} ratio '{}' is not a valid decimal: {}",
                i, tier.ratio, e
            )
        })?;
        if _ratio < Decimal::ZERO {
            return Err(format!("Tier {} ratio must be >= 0, got {}", i, _ratio));
        }

        if i < tiers.len() - 1 {
            match &tier.up_to {
                None => {
                    return Err(format!(
                        "Tier {} must have up_to (only last tier can be None)",
                        i
                    ));
                }
                Some(up_to_str) => {
                    let up_to = Decimal::from_str_exact(up_to_str).map_err(|e| {
                        format!(
                            "Tier {} up_to '{}' is not a valid decimal: {}",
                            i, up_to_str, e
                        )
                    })?;
                    if up_to <= prev_boundary {
                        return Err(format!(
                            "Tier {} up_to ({}) must be strictly greater than previous boundary ({})",
                            i, up_to, prev_boundary
                        ));
                    }
                    prev_boundary = up_to;
                }
            }
        }
    }

    Ok(())
}

/// Configuration runtime modifiable dynamiquement.
///
/// Ces paramètres peuvent être changés par le Coordinator via une transaction
/// `PlainPayload::ConfigUpdate`. Ils sont persistés dans RocksDB et chargés
/// au démarrage du nœud.
///
/// # Single Writer Mode (Private DAG)
/// En mode Single Writer, seuls le Coordinator et le Treasury reçoivent les fees.
/// - `coordinator_fee_bps` : Part du Coordinator (défaut: 67%)
/// - `treasury_fee_bps` : Part du Treasury (défaut: 33%)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RuntimeConfig {
    /// Taux de commission sur les transactions (en basis points, 100 = 1%)
    pub fee_rate_bps: u32,

    /// Frais fixes par transaction (ex: "0.001")
    pub base_fee: String,

    /// Part des fees allant au Coordinator (en basis points, 6700 = 67%)
    /// [SINGLE WRITER] Remplace l'ancien `platform_fee_bps`
    pub coordinator_fee_bps: u32,

    /// Part des fees allant au Treasury (en basis points, 3300 = 33%)
    /// [SINGLE WRITER] Remplace l'ancien `node_fee_bps`
    pub treasury_fee_bps: u32,

    /// Nombre minimum de bits de zéro pour le PoW
    pub min_pow_bits: u8,

    /// Maximum de tokens mintables par bloc
    pub max_mint_per_block: u64,

    /// Minting autorisé ou non (kill switch)
    pub mint_enabled: bool,

    /// Barème de fees par paliers. Si non vide, remplace fee_rate_bps pour le calcul.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fee_tiers: Vec<FeeTier>,

    /// Distribution N-way des fees. Si None, utilise coordinator_fee_bps/treasury_fee_bps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee_distribution: Option<crate::FeeDistributionConfig>,

    /// Frais fixe sur le minting de tokens custom (ex: "1.0" PMS). None = pas de mint fee.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mint_fee_base: Option<String>,
    /// Ratio sur le montant minté (ex: "0.01" = 1%). None = pas de ratio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mint_fee_ratio: Option<String>,

    /// Fee one-time pour la création de token (ex: "100" PMS). None = pas de fee.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_creation_fee: Option<String>,

    /// Fee sur le mint de NFT (ex: "0.5" PMS). None = pas de fee.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nft_mint_fee: Option<String>,
    /// Types de NFT exemptés de fee (ex: ["cube", "reward"]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nft_fee_exempt_types: Vec<String>,

    // ═══════════════════════════════════════════════════════════════════════
    // Economics — Fee Burn, Contract Fee, Storage Fee, Dynamic Fee
    // ═══════════════════════════════════════════════════════════════════════
    /// Percentage of tx fees permanently burned (basis points). 3000 = 30%. Default: 0.
    #[serde(default)]
    pub burn_rate_bps: u32,
    /// Fee for deploying/registering a smart contract (ex: "10.0" PMS). None = no fee.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_deployment_fee: Option<String>,
    /// Storage fee per KB of payload data (ex: "0.01" PMS). None = disabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_fee_per_kb: Option<String>,
    /// Enable congestion-based dynamic fee multiplier. Default: false.
    #[serde(default)]
    pub dynamic_fee_enabled: bool,
    /// Target TPS for dynamic fee calculation. Default: 100.
    #[serde(default)]
    pub target_tps: u32,
    /// Maximum fee multiplier under congestion. Default: 5.0.
    #[serde(default)]
    pub max_fee_multiplier: f64,

    // ═══════════════════════════════════════════════════════════════════════
    // Couloir d'émission sous gouvernance (plan §4 / spec §5, P3)
    // ═══════════════════════════════════════════════════════════════════════
    // Le couloir (`supply × clamp(target, floor, ceiling) × frac_année`) était
    // boot-only dans `FeesSettings`. Mirroré ici pour être gouverné (timelock
    // Constitution). `None` = pas encore gouverné ⇒ `EmissionGate` retombe sur
    // les valeurs de boot (`FeesSettings`). En basis points (1000 = 10 %/an) pour
    // garder `ConfigUpdate: Eq` (les f64 ne l'implémentent pas).
    /// Plafond DUR du couloir (bps/an). `None` = valeur de boot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emission_ceiling_bps: Option<u32>,
    /// Plancher du couloir (bps/an). `None` = valeur de boot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emission_floor_bps: Option<u32>,
    /// Taux cible d'émission (bps/an). `None` = valeur de boot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emission_target_bps: Option<u32>,
    /// Durée d'une période d'émission (secondes). `None` = valeur de boot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emission_epoch_duration_sec: Option<u64>,

    /// Couloir gouverné du `gas_rate` déclaré par un émetteur de token
    /// (protocole 2.9) : prix minimum d'une unité d'asset custom, en PMS.
    /// `None` = pas de plancher.
    ///
    /// Pourquoi un couloir et pas juste un plancher : l'émetteur a intérêt à
    /// SOUS-déclarer (son pool se vide moins vite), et c'est le plancher de
    /// frais réseau qui couvre ce cas. Mais en mode `Disabled`/`Preferred`
    /// c'est l'UTILISATEUR qui paie — un émetteur malveillant pourrait
    /// sur-déclarer pour faire brûler le PMS de ses propres utilisateurs. Le
    /// couloir ferme les deux côtés.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gas_rate_min: Option<String>,
    /// Borne haute du couloir. `None` = pas de plafond.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gas_rate_max: Option<String>,
    /// Franchise d'amorçage créditée à la réserve d'un asset à sa création
    /// (protocole 2.9 §7), en PMS. `None`/`0` = désactivée.
    ///
    /// Résout le problème de l'œuf et la poule : un token neuf dont la réserve
    /// est vide est bloqué en écriture dès la première seconde. La franchise est
    /// du crédit OFFERT — donc **non retirable**, sinon créer un token puis
    /// retirer la franchise serait un faucet.
    ///
    /// Invariant impératif : elle doit rester **strictement inférieure** au
    /// `token_creation_fee` effectif, sans quoi créer des tokens en série
    /// devient un moyen rentable de farmer de la capacité DAG gratuite. Vérifié
    /// à l'octroi, sur les frais RÉSOLUS (les deux valeurs sont surchargeables
    /// par ledger).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gas_franchise_pms: Option<String>,

    // ═══════════════════════════════════════════════════════════════════════
    // Mode restreint — « boucle fermée » (protocole 2.10)
    // ═══════════════════════════════════════════════════════════════════════
    /// Mode restreint : le réseau se comporte comme une **boucle fermée**.
    ///
    /// Trois effets, chacun ajouté par une phase du protocole 2.10 :
    /// 1. la surface API **custodiale** est fermée (aucun endpoint n'accepte de
    ///    clé privée dans un corps de requête) ;
    /// 2. un transfert ne peut aller que vers une **adresse d'accepteur
    ///    enregistrée** — pas de pair-à-pair ;
    /// 3. le **bridge** est désactivé (sortir vers une chaîne tierce ferait
    ///    quitter la boucle).
    ///
    /// # Pourquoi ce paramètre est gouverné en palier `Constitution`
    ///
    /// Ce drapeau n'est pas un réglage opérationnel : il décrit ce que les
    /// **porteurs** ont le droit de faire de leurs avoirs. Un opérateur qui
    /// pourrait le lever à volonté n'aurait jamais réellement restreint quoi que
    /// ce soit — il aurait accordé une permission révocable. C'est exactement ce
    /// que les régimes d'exclusion regardent (réseau limité, actif en boucle
    /// fermée) : le **droit du porteur**, pas l'état d'un serveur à un instant t.
    ///
    /// D'où l'asymétrie, câblée dans `governance_policy` :
    /// - **activer** le mode restreint = resserrage ⇒ **instantané** ;
    /// - **le lever** = desserrage ⇒ palier `Constitution`, soit **45 jours**
    ///   de préavis public, ancré dans le DAG, que le protocole refuse
    ///   d'abréger (`persist_block` rejette tout `enact` anticipé).
    ///
    /// Limite connue, à ne pas surestimer : 45 jours d'engagement public ne
    /// valent pas de l'immuabilité. Pour qu'un actif soit *définitivement* en
    /// boucle fermée, la restriction doit être portée par l'actif lui-même et
    /// gravée à son enregistrement — c'est la `TransferPolicy` par actif de la
    /// phase 4, sur le modèle de `royalty_bps` (immuable, ré-dérivée du
    /// registre par le validateur, jamais lue depuis le bloc).
    #[serde(default)]
    pub restricted_mode: bool,

    /// Nombre MAXIMUM d'accepteurs inscrits, quand le mode restreint est actif
    /// (protocole 2.10 P5). `None` = illimité (défaut, rétrocompatible).
    ///
    /// # Le trou que ce plafond referme
    ///
    /// Toute la feature repose sur une asymétrie de coût : fermer la boucle est
    /// instantané, l'ouvrir coûte 45 jours de préavis public. Mais
    /// `AcceptorUpdate` est un acte d'exploitation, hors gouvernance — donc sans
    /// plafond, un opérateur pouvait **annuler l'effet de la boucle fermée
    /// instantanément** en inscrivant tous les porteurs comme accepteurs,
    /// pendant que `restricted_mode` continuait d'afficher `true`. L'engagement
    /// s'affichait comme tenu alors que sa substance avait disparu.
    ///
    /// Le plafond ne prouve pas qu'un réseau est « limité » — 200 accepteurs
    /// peuvent être 200 porteurs déguisés. Mais il **borne** l'abus, et le
    /// relever passe par la gouvernance : la nullification silencieuse devient
    /// impossible, elle exige un préavis public.
    ///
    /// Asymétrie, comme partout : **poser ou baisser** le plafond est instantané
    /// (resserrage), le **hausser ou le retirer** coûte le timelock plein.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_acceptors: Option<u32>,

    /// Profil de lancement (0.35.0 A2, cf. [`crate::LaunchProfile`]).
    ///
    /// Défaut `Open` : comme le mode restreint, `closed_loop` est un engagement
    /// que l'opérateur PREND (entrée instantanée), jamais un état subi au
    /// redémarrage. Le quitter coûte 45 jours (palier `Constitution`).
    #[serde(default)]
    pub launch_profile: crate::LaunchProfile,

    /// Interrupteurs de fonctionnalités gouvernés (cf. [`crate::FeatureSet`]).
    ///
    /// Invariant vérifié par [`RuntimeConfig::apply_update`] : sous
    /// `closed_loop`, aucun interrupteur de
    /// [`crate::Feature::forbidden_by_closed_loop`] n'est allumé.
    #[serde(default)]
    pub features: crate::FeatureSet,

    /// Allocation initiale (PMS natif, chaîne décimale) autorisée par l'entrée
    /// en `closed_loop` (0.35.0 A3) — enregistrée dans le DAG par
    /// `ConfigUpdate::SetLaunchProfile`, donc identique sur tous les nœuds. Le
    /// consensus n'accepte qu'UN mint `MintClaim::Genesis`, de ce montant exact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub genesis_supply: Option<String>,

    /// Limites de transfert gouvernées (0.35.0 A6, cf. [`crate::TransferLimits`]).
    ///
    /// Défaut : aucune limite (comportement historique, et lecture d'une config
    /// persistée avant 0.35.0). Changées uniquement par
    /// `ConfigUpdate::SetTransferLimits` ; appliquées au consensus
    /// (`persist_block`), donc aussi aux blocs bruts et reçus en P2P.
    #[serde(default, skip_serializing_if = "crate::TransferLimits::is_unset")]
    pub transfer_limits: crate::TransferLimits,

    /// Politiques de règlement des gains de jeu (0.36.0 B1), par actif custom :
    /// qui peut créer l'actif par lots `GameSettle`, sous quelles bornes. Vide
    /// par défaut (aucun jeu ne peut rien créer). Changées par
    /// `ConfigUpdate::SetGamePolicy`, appliquées au consensus.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub game_settlement: std::collections::BTreeMap<String, crate::GamePolicy>,

    /// Couloir des récompenses aux détenteurs du ledger (0.40.0 B3) : bornes de
    /// toute politique qui s'y inscrit. `None` = aucune politique admise.
    /// Changé par `ConfigUpdate::SetHolderRewardCorridor` (palier Constitution).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder_rewards_corridor: Option<crate::HolderRewardCorridor>,

    /// Politique de récompense du PMS natif votée sur le ledger main (0.40.0
    /// B3). C'est la valeur gouvernée ; son effet suit le calendrier du
    /// consensus (début de la période suivante). Changée par
    /// `ConfigUpdate::SetNativeHolderRewardPolicy` (palier Constitution),
    /// refusée hors du main et sous `closed_loop`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_holder_rewards: Option<crate::HolderRewardPolicy>,

    /// Autorité froide du ledger (0.37.0 B4e) : l'ensemble M-of-N dont les
    /// approbations sont exigées au consensus pour les actes privilégiés.
    /// `None` = pas d'autorité froide (la clé Coordinator suffit). Changée par
    /// `ConfigUpdate::SetAuthority` (palier Constitution). En `Arc` : la
    /// config est clonée de son cache à chaque bloc, l'ensemble (jusqu'à 16
    /// clés) ne l'est pas.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority: Option<std::sync::Arc<crate::AuthoritySet>>,

    /// Block ID où cette config a été appliquée (vide = config initiale)
    pub updated_at_block: String,

    /// Timestamp Unix (ms) de la dernière mise à jour
    pub updated_at_timestamp: i64,
}

impl RuntimeConfig {
    /// Vérifie qu'un `gas_rate` déclaré tient dans le couloir gouverné.
    ///
    /// **Source unique** partagée par le handler HTTP ET l'arm consensus — le
    /// consensus ne fait jamais confiance à la couche HTTP, mais les deux
    /// doivent appliquer EXACTEMENT la même règle. Deux copies manuscrites
    /// avaient déjà divergé sur le cas non-parseable.
    ///
    /// Prend le taux **déjà parsé** (cf. `validate_sponsor_fields`, qui le
    /// renvoie) : pas de re-parsing, donc pas de branche de repli silencieuse.
    /// Une borne stockée non-parseable est ignorée — une config corrompue ne
    /// doit pas bloquer un émetteur légitime, le format des bornes étant validé
    /// à l'écriture de la config.
    pub fn check_gas_rate_corridor(&self, gas_rate: Option<Decimal>) -> Result<(), String> {
        let Some(rate) = gas_rate else {
            return Ok(());
        };
        let bound = |raw: &Option<String>| {
            raw.as_deref()
                .map(str::trim)
                .and_then(|s| Decimal::from_str_exact(s).ok())
        };
        if let Some(min) = bound(&self.gas_rate_min)
            && rate < min
        {
            return Err(format!(
                "gas_rate below the governed corridor minimum ({min})"
            ));
        }
        if let Some(max) = bound(&self.gas_rate_max)
            && rate > max
        {
            return Err(format!(
                "gas_rate above the governed corridor maximum ({max})"
            ));
        }
        Ok(())
    }
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            fee_rate_bps: 300,                 // 3% de commission totale
            base_fee: "0.0000001".to_string(), // Frais fixes par défaut
            coordinator_fee_bps: 6700,         // 67% des fees au Coordinator
            treasury_fee_bps: 3300,            // 33% des fees au Treasury
            min_pow_bits: 8,                   // Difficulté minimale
            max_mint_per_block: 1_000_000,
            mint_enabled: true,
            fee_tiers: Vec::new(),
            fee_distribution: None,
            mint_fee_base: None,
            mint_fee_ratio: None,
            token_creation_fee: None,
            nft_mint_fee: None,
            nft_fee_exempt_types: Vec::new(),
            burn_rate_bps: 0,
            contract_deployment_fee: None,
            storage_fee_per_kb: None,
            dynamic_fee_enabled: false,
            target_tps: 100,
            max_fee_multiplier: 5.0,
            emission_ceiling_bps: None,
            emission_floor_bps: None,
            emission_target_bps: None,
            emission_epoch_duration_sec: None,
            gas_rate_min: None,
            gas_rate_max: None,
            gas_franchise_pms: None,
            // Défaut ouvert : le mode restreint est un engagement que l'opérateur
            // PREND (activation instantanée), jamais un état dans lequel il se
            // retrouve sans l'avoir décidé. Un défaut à `true` ferait basculer en
            // boucle fermée tout déploiement existant au premier redémarrage.
            restricted_mode: false,
            max_acceptors: None,
            launch_profile: crate::LaunchProfile::Open,
            features: crate::FeatureSet::default(),
            genesis_supply: None,
            transfer_limits: crate::TransferLimits::default(),
            game_settlement: std::collections::BTreeMap::new(),
            holder_rewards_corridor: None,
            native_holder_rewards: None,
            authority: None,
            updated_at_block: String::new(),
            updated_at_timestamp: 0,
        }
    }
}

impl RuntimeConfig {
    /// Crée une nouvelle config avec les valeurs par défaut.
    pub fn new() -> Self {
        Self::default()
    }

    /// Applique une mise à jour, valide le résultat, et retourne la nouvelle config.
    /// La validation globale (`validate_fee_config`) s'exécute une seule fois
    /// après toutes les mutations (y compris les sous-updates d'un BatchUpdate).
    pub fn apply_update(
        &self,
        update: &ConfigUpdate,
        block_id: &str,
        timestamp: i64,
    ) -> Result<Self, String> {
        let result = self.apply_update_inner(update, block_id, timestamp)?;
        result.validate_fee_config()?;
        if let Some(feature) = result.closed_loop_violation() {
            return Err(format!(
                "feature '{}' is forbidden by the closed_loop launch profile",
                feature.as_str()
            ));
        }
        Ok(result)
    }

    /// `true` si ce ledger a besoin d'un jour du DAG (`ChainDay`) : limites
    /// journalières (0.35.0 A6), politique de jeu (0.36.0 B1), ou récompenses
    /// aux détenteurs (0.40.0 B3 — interrupteur allumé, couloir ou politique
    /// native posé : une politique ne s'inscrit qu'à un jour du DAG, et ses
    /// périodes s'y comptent).
    pub fn needs_chain_day(&self) -> bool {
        self.transfer_limits.needs_chain_day()
            || !self.game_settlement.is_empty()
            || self.features.get(crate::Feature::HolderRewards)
            || self.holder_rewards_corridor.is_some()
            || self.native_holder_rewards.is_some()
    }

    /// Le réseau est-il en profil `closed_loop` ?
    pub fn is_closed_loop(&self) -> bool {
        self.launch_profile == crate::LaunchProfile::ClosedLoop
    }

    /// Allocation initiale enregistrée, en décimal (`None` si aucune ou illisible).
    pub fn genesis_supply_amount(&self) -> Option<Decimal> {
        self.genesis_supply
            .as_deref()
            .and_then(|s| Decimal::from_str_exact(s.trim()).ok())
    }

    /// Premier interrupteur allumé que le profil courant interdit, s'il y en a
    /// un. `None` hors `closed_loop`.
    ///
    /// C'est l'invariant du profil : [`RuntimeConfig::apply_update`] le vérifie
    /// sur la config RÉSULTANTE, donc tout chemin qui applique une mise à jour
    /// (bloc brut, enact, batch) y passe — y compris un `BatchUpdate` qui
    /// allumerait un interrupteur interdit sans quitter le profil.
    pub fn closed_loop_violation(&self) -> Option<crate::Feature> {
        if !self.is_closed_loop() {
            return None;
        }
        crate::Feature::ALL
            .into_iter()
            .find(|f| f.forbidden_by_closed_loop() && self.features.get(*f))
            // Une politique de récompense du PMS natif EST une rémunération des
            // avoirs, même interrupteur éteint : le profil l'interdit aussi.
            .or_else(|| {
                self.native_holder_rewards
                    .is_some()
                    .then_some(crate::Feature::HolderRewards)
            })
    }

    /// L'interrupteur que `update` allumerait en violation du profil, évalué
    /// sur la config résultante — pour refuser une proposition dès son annonce,
    /// sans attendre l'enact. Une mise à jour invalide pour une autre raison
    /// renvoie `None` (son refus vient d'ailleurs).
    pub fn feature_forbidden_by(&self, update: &ConfigUpdate) -> Option<crate::Feature> {
        self.apply_update_inner(update, "", 0)
            .ok()?
            .closed_loop_violation()
    }

    /// Applique les mutations sans validation globale (utilisé en interne par BatchUpdate).
    /// Valide eagerly les données malformées (tiers invalides, distribution invalide).
    fn apply_update_inner(
        &self,
        update: &ConfigUpdate,
        block_id: &str,
        timestamp: i64,
    ) -> Result<Self, String> {
        let mut new_config = self.clone();
        new_config.updated_at_block = block_id.to_string();
        new_config.updated_at_timestamp = timestamp;

        match update {
            ConfigUpdate::SetFeeRate { bps } => {
                new_config.fee_rate_bps = *bps;
            }
            ConfigUpdate::SetBaseFee { fee } => {
                new_config.base_fee = fee.clone();
            }
            ConfigUpdate::SetCoordinatorFee { bps } => {
                new_config.coordinator_fee_bps = *bps;
            }
            ConfigUpdate::SetTreasuryFee { bps } => {
                new_config.treasury_fee_bps = *bps;
            }
            ConfigUpdate::SetMinPow { bits } => {
                new_config.min_pow_bits = *bits;
            }
            ConfigUpdate::SetGasRateCorridor { min, max } => {
                new_config.gas_rate_min = min.clone();
                new_config.gas_rate_max = max.clone();
            }
            ConfigUpdate::SetGasFranchise { amount } => {
                new_config.gas_franchise_pms = amount.clone();
            }
            ConfigUpdate::SetMaxMint { amount } => {
                new_config.max_mint_per_block = *amount;
            }
            ConfigUpdate::SetMintEnabled { enabled } => {
                new_config.mint_enabled = *enabled;
            }
            ConfigUpdate::SetRestrictedMode { enabled } => {
                new_config.restricted_mode = *enabled;
            }
            ConfigUpdate::SetMaxAcceptors { max } => {
                new_config.max_acceptors = *max;
            }
            ConfigUpdate::SetEmissionCorridor {
                ceiling_bps,
                floor_bps,
                target_bps,
                epoch_duration_sec,
            } => {
                // Cohérence du couloir : floor <= target <= ceiling, et une période
                // non nulle (sinon division par zéro dans le calcul de budget).
                if floor_bps > target_bps || target_bps > ceiling_bps {
                    return Err(format!(
                        "invalid emission corridor: require floor({floor_bps}) <= target({target_bps}) <= ceiling({ceiling_bps}) bps"
                    ));
                }
                if *epoch_duration_sec == 0 {
                    return Err(
                        "invalid emission corridor: epoch_duration_sec must be > 0".to_string()
                    );
                }
                new_config.emission_ceiling_bps = Some(*ceiling_bps);
                new_config.emission_floor_bps = Some(*floor_bps);
                new_config.emission_target_bps = Some(*target_bps);
                new_config.emission_epoch_duration_sec = Some(*epoch_duration_sec);
            }
            ConfigUpdate::SetFeeTiers { tiers } => {
                validate_fee_tiers(tiers)?;
                new_config.fee_tiers = tiers.clone();
            }
            ConfigUpdate::ClearFeeTiers => {
                new_config.fee_tiers.clear();
            }
            ConfigUpdate::SetFeeDistribution { beneficiaries } => {
                let dist = crate::FeeDistributionConfig {
                    beneficiaries: beneficiaries.clone(),
                };
                dist.validate()?;
                new_config.fee_distribution = Some(dist);
            }
            ConfigUpdate::SetMintFee { base, ratio } => {
                new_config.mint_fee_base = base.clone();
                new_config.mint_fee_ratio = ratio.clone();
            }
            ConfigUpdate::SetTokenCreationFee { fee } => {
                new_config.token_creation_fee = fee.clone();
            }
            ConfigUpdate::SetNftMintFee { fee } => {
                new_config.nft_mint_fee = fee.clone();
            }
            ConfigUpdate::SetNftFeeExemptTypes { types } => {
                new_config.nft_fee_exempt_types = types.clone();
            }
            ConfigUpdate::SetBurnRate { bps } => {
                if *bps > 10_000 {
                    return Err(format!("burn_rate_bps must be <= 10000, got {}", bps));
                }
                new_config.burn_rate_bps = *bps;
            }
            ConfigUpdate::SetContractDeploymentFee { fee } => {
                new_config.contract_deployment_fee = fee.clone();
            }
            ConfigUpdate::SetStorageFeePerKb { fee } => {
                new_config.storage_fee_per_kb = fee.clone();
            }
            ConfigUpdate::SetDynamicFee {
                enabled,
                target_tps,
                max_multiplier,
            } => {
                new_config.dynamic_fee_enabled = *enabled;
                if let Some(tps) = target_tps {
                    new_config.target_tps = *tps;
                }
                if let Some(mult_str) = max_multiplier {
                    let mult: f64 = mult_str
                        .parse()
                        .map_err(|_| format!("invalid max_multiplier: {}", mult_str))?;
                    new_config.max_fee_multiplier = mult;
                }
            }
            ConfigUpdate::SetLaunchProfile {
                profile,
                genesis_supply,
            } => {
                new_config.launch_profile = *profile;
                if let Some(raw) = genesis_supply {
                    if *profile != crate::LaunchProfile::ClosedLoop {
                        return Err("genesis_supply is only valid when entering closed_loop".into());
                    }
                    match Decimal::from_str_exact(raw.trim()) {
                        Ok(v) if v > Decimal::ZERO => {
                            new_config.genesis_supply = Some(v.normalize().to_string());
                        }
                        _ => return Err(format!("invalid genesis_supply: {raw:?}")),
                    }
                }
                // Entrer en boucle fermée éteint d'office tout ce qu'elle
                // interdit : un seul bloc de resserrage suffit, et l'invariant
                // de `apply_update` tient dès cet instant.
                if *profile == crate::LaunchProfile::ClosedLoop {
                    for f in crate::Feature::ALL {
                        if f.forbidden_by_closed_loop() {
                            new_config.features.set(f, false);
                        }
                    }
                    new_config.native_holder_rewards = None;
                }
            }
            ConfigUpdate::SetFeature { feature, enabled } => {
                new_config.features.set(*feature, *enabled);
            }
            ConfigUpdate::SetTransferLimits { limits } => {
                limits.validate()?;
                new_config.transfer_limits = limits.clone();
            }
            ConfigUpdate::SetAuthority { authority } => {
                if let Some(a) = authority {
                    a.validate()?;
                }
                new_config.authority = authority.clone().map(std::sync::Arc::new);
            }
            ConfigUpdate::SetGamePolicy { asset_id, policy } => {
                if asset_id.trim().is_empty() {
                    return Err("game policy: empty asset_id".into());
                }
                match policy {
                    Some(p) => {
                        p.validate()?;
                        new_config.game_settlement.insert(asset_id.clone(), p.clone());
                    }
                    None => {
                        new_config.game_settlement.remove(asset_id);
                    }
                }
            }
            ConfigUpdate::SetHolderRewardCorridor { corridor } => {
                if let Some(c) = corridor {
                    c.validate()?;
                }
                new_config.holder_rewards_corridor = corridor.clone();
            }
            ConfigUpdate::SetNativeHolderRewardPolicy { policy } => {
                if let Some(p) = policy {
                    p.validate()?;
                }
                new_config.native_holder_rewards = policy.clone();
            }
            ConfigUpdate::BatchUpdate(updates) => {
                for u in updates {
                    new_config = new_config.apply_update_inner(u, block_id, timestamp)?;
                }
            }
        }

        Ok(new_config)
    }

    /// Valide que coordinator_fee_bps + treasury_fee_bps = 10000 (100%).
    pub fn validate_fee_split(&self) -> Result<(), String> {
        let total = self.coordinator_fee_bps + self.treasury_fee_bps;
        if total != 10000 {
            return Err(format!(
                "Coordinator + Treasury fees must sum to 10000 bps (100%), got {} bps",
                total
            ));
        }
        Ok(())
    }

    /// Validation globale de la config fee.
    /// - Si `fee_distribution` est active : valide la somme des bps
    /// - Sinon : valide coordinator_fee_bps + treasury_fee_bps
    /// - Si `fee_tiers` non vide : valide l'ordre et le catch-all
    pub fn validate_fee_config(&self) -> Result<(), String> {
        match &self.fee_distribution {
            Some(dist) => dist.validate()?,
            None => self.validate_fee_split()?,
        }
        if !self.fee_tiers.is_empty() {
            validate_fee_tiers(&self.fee_tiers)?;
        }
        Ok(())
    }
}

/// Type de mise à jour de configuration.
///
/// Envoyé dans un bloc signé par le Coordinator via `PlainPayload::ConfigUpdate`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum ConfigUpdate {
    /// Modifier le taux de commission (basis points, max 10000 = 100%)
    SetFeeRate { bps: u32 },

    /// Modifier les frais fixes
    SetBaseFee { fee: String },

    /// Modifier la part du Coordinator (basis points, max 10000 = 100%)
    /// [SINGLE WRITER] Remplace l'ancien `SetPlatformFee`
    SetCoordinatorFee { bps: u32 },

    /// Modifier la part du Treasury (basis points, max 10000 = 100%)
    /// [SINGLE WRITER] Remplace l'ancien `SetNodeFee`
    SetTreasuryFee { bps: u32 },

    /// Modifier la difficulté PoW minimale
    SetMinPow { bits: u8 },

    /// Modifier le maximum de tokens par mint
    SetMaxMint { amount: u64 },

    /// Activer/désactiver le minting
    SetMintEnabled { enabled: bool },

    /// Activer/lever le **mode restreint** (boucle fermée, protocole 2.10).
    ///
    /// Palier `Constitution`. Asymétrique par construction :
    /// - `enabled: true` (activer) = resserrage ⇒ **instantané** ;
    /// - `enabled: false` (lever) = desserrage ⇒ **45 jours** de préavis public.
    ///
    /// Voir [`RuntimeConfig::restricted_mode`] pour le raisonnement complet.
    SetRestrictedMode { enabled: bool },

    /// Plafonner le nombre d'accepteurs inscrits (protocole 2.10 P5).
    /// `None` = illimité. Palier `Constitution` : hausser ce plafond, c'est
    /// élargir la boucle — matériellement le même acte que lever le mode.
    SetMaxAcceptors { max: Option<u32> },

    /// Définir un barème de fees par paliers (remplace fee_rate_bps si non vide)
    SetFeeTiers { tiers: Vec<FeeTier> },

    /// Supprimer les paliers (revenir au fee_rate_bps linéaire)
    ClearFeeTiers,

    /// Définir la distribution N-way des fees
    SetFeeDistribution {
        beneficiaries: Vec<crate::FeeBeneficiary>,
    },

    /// Modifier les fees de minting (base fixe + ratio sur montant)
    SetMintFee {
        base: Option<String>,
        ratio: Option<String>,
    },

    /// Modifier le fee de création de token
    SetTokenCreationFee { fee: Option<String> },

    /// Modifier le fee de mint NFT
    SetNftMintFee { fee: Option<String> },

    /// Modifier les types de NFT exemptés de fee
    SetNftFeeExemptTypes { types: Vec<String> },

    /// Modifier le taux de burn des fees (basis points, 3000 = 30%)
    SetBurnRate { bps: u32 },

    /// Modifier le fee de déploiement de contrat
    SetContractDeploymentFee { fee: Option<String> },

    /// Modifier le fee de stockage par KB
    SetStorageFeePerKb { fee: Option<String> },

    /// Activer/désactiver les fees dynamiques (congestion)
    SetDynamicFee {
        enabled: bool,
        target_tps: Option<u32>,
        /// Max multiplier as string (ex: "5.0") since f64 can't impl Eq
        max_multiplier: Option<String>,
    },

    /// Définir le couloir d'émission gouverné (plan §4 / spec §5). En basis
    /// points/an (1000 = 10 %). Palier Constitution. Hausser le plafond/cible =
    /// desserrage (timelock plein) ; baisser = resserrage (instantané).
    SetEmissionCorridor {
        ceiling_bps: u32,
        floor_bps: u32,
        target_bps: u32,
        epoch_duration_sec: u64,
    },

    /// Définir le couloir gouverné du `gas_rate` de sponsorisation (protocole
    /// 2.9). Montants decimal string (`None` = borne absente). Resserrer le
    /// couloir n'invalide PAS les registres existants : le couloir est vérifié
    /// à l'écriture d'une politique, pas à la lecture.
    SetGasRateCorridor {
        min: Option<String>,
        max: Option<String>,
    },

    /// Définir la franchise d'amorçage des réserves de sponsorisation
    /// (protocole 2.9 §7). `None` = désactivée.
    SetGasFranchise { amount: Option<String> },

    /// Changer le **profil de lancement** (0.35.0 A2).
    ///
    /// Palier `Constitution`. Entrer en `closed_loop` = resserrage ⇒
    /// instantané, et éteint d'office les interrupteurs qu'il interdit ; le
    /// quitter = desserrage ⇒ 45 jours de préavis public.
    SetLaunchProfile {
        profile: crate::LaunchProfile,
        /// Allocation initiale autorisée à l'entrée en `closed_loop` (cf.
        /// `RuntimeConfig::genesis_supply`). Absente des blocs antérieurs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        genesis_supply: Option<String>,
    },

    /// Allumer ou éteindre un **interrupteur de fonctionnalité** (0.35.0 A2).
    ///
    /// Palier [`crate::Feature::governance_tier`]. Éteindre = resserrage
    /// (instantané) ; allumer = desserrage (timelock plein). Sous
    /// `closed_loop`, allumer un interrupteur interdit est refusé quel que soit
    /// le palier (invariant de [`RuntimeConfig::apply_update`]).
    SetFeature {
        feature: crate::Feature,
        enabled: bool,
    },

    /// Remplacer les **limites de transfert** (0.35.0 A6, cf.
    /// [`crate::TransferLimits`]). Palier `Policy`. Baisser ou poser une
    /// limite, retirer une exemption = resserrage (instantané) ; relever ou
    /// retirer une limite, ajouter une exemption = desserrage (15 jours).
    SetTransferLimits { limits: crate::TransferLimits },

    /// Installe, remplace ou retire l'autorité froide du ledger (0.37.0 B4e).
    /// Palier Constitution. Installer resserre (instantané) ; changer ou
    /// retirer desserre (45 jours + quorum de l'ensemble courant). Toute
    /// installation porte aussi un quorum du NOUVEL ensemble (preuve de
    /// possession), vérifié au consensus.
    SetAuthority {
        /// Le nouvel ensemble, ou `None` pour retirer l'autorité.
        authority: Option<crate::AuthoritySet>,
    },
    /// Poser, remplacer (`Some`) ou retirer (`None`) la **politique de jeu**
    /// d'un actif custom (0.36.0 B1, cf. [`crate::GamePolicy`]). Palier
    /// `Policy`. Retirer, ôter une clé ou baisser une borne = resserrage
    /// (instantané) ; créer, ajouter une clé ou monter une borne = desserrage
    /// (15 jours).
    SetGamePolicy {
        asset_id: String,
        policy: Option<crate::GamePolicy>,
    },

    /// Poser, remplacer (`Some`) ou retirer (`None`) le **couloir des
    /// récompenses aux détenteurs** du ledger (0.40.0 B3, cf.
    /// [`crate::HolderRewardCorridor`]). Palier `Constitution`. Retirer ou
    /// resserrer = instantané ; poser ou élargir = 45 jours.
    SetHolderRewardCorridor {
        corridor: Option<crate::HolderRewardCorridor>,
    },

    /// Poser, remplacer (`Some`) ou retirer (`None`) la **politique de
    /// récompense du PMS natif** (0.40.0 B3, cf. [`crate::HolderRewardPolicy`]),
    /// sur le ledger main seulement. Palier `Constitution`. L'effet suit le
    /// calendrier du consensus : début de la période suivante.
    SetNativeHolderRewardPolicy {
        policy: Option<crate::HolderRewardPolicy>,
    },

    /// Appliquer plusieurs updates en une transaction
    BatchUpdate(Vec<ConfigUpdate>),
}

impl ConfigUpdate {
    /// Retourne une description humaine de la mise à jour.
    pub fn description(&self) -> String {
        match self {
            Self::SetFeeRate { bps } => format!("SetFeeRate({}bps)", bps),
            Self::SetBaseFee { fee } => format!("SetBaseFee({})", fee),
            Self::SetGasFranchise { amount } => {
                format!("SetGasFranchise({})", amount.as_deref().unwrap_or("none"))
            }
            Self::SetGasRateCorridor { min, max } => format!(
                "SetGasRateCorridor(min={}, max={})",
                min.as_deref().unwrap_or("none"),
                max.as_deref().unwrap_or("none")
            ),
            Self::SetCoordinatorFee { bps } => format!("SetCoordinatorFee({}bps)", bps),
            Self::SetTreasuryFee { bps } => format!("SetTreasuryFee({}bps)", bps),
            Self::SetMinPow { bits } => format!("SetMinPow({}bits)", bits),
            Self::SetMaxMint { amount } => format!("SetMaxMint({})", amount),
            Self::SetMintEnabled { enabled } => format!("SetMintEnabled({})", enabled),
            Self::SetRestrictedMode { enabled } => format!("SetRestrictedMode({})", enabled),
            Self::SetMaxAcceptors { max } => match max {
                Some(n) => format!("SetMaxAcceptors({n})"),
                None => "SetMaxAcceptors(unlimited)".to_string(),
            },
            Self::SetFeeTiers { tiers } => format!("SetFeeTiers({} tiers)", tiers.len()),
            Self::ClearFeeTiers => "ClearFeeTiers".to_string(),
            Self::SetFeeDistribution { beneficiaries } => {
                format!("SetFeeDistribution({} beneficiaries)", beneficiaries.len())
            }
            Self::SetMintFee { base, ratio } => {
                format!("SetMintFee(base={:?}, ratio={:?})", base, ratio)
            }
            Self::SetTokenCreationFee { fee } => format!("SetTokenCreationFee({:?})", fee),
            Self::SetNftMintFee { fee } => format!("SetNftMintFee({:?})", fee),
            Self::SetNftFeeExemptTypes { types } => {
                format!("SetNftFeeExemptTypes({:?})", types)
            }
            Self::SetBurnRate { bps } => format!("SetBurnRate({}bps)", bps),
            Self::SetContractDeploymentFee { fee } => {
                format!("SetContractDeploymentFee({:?})", fee)
            }
            Self::SetStorageFeePerKb { fee } => format!("SetStorageFeePerKb({:?})", fee),
            Self::SetDynamicFee {
                enabled,
                target_tps,
                max_multiplier,
            } => {
                format!(
                    "SetDynamicFee(enabled={}, target_tps={:?}, max={:?})",
                    enabled, target_tps, max_multiplier
                )
            }
            Self::SetEmissionCorridor {
                ceiling_bps,
                floor_bps,
                target_bps,
                epoch_duration_sec,
            } => format!(
                "SetEmissionCorridor(ceiling={ceiling_bps}bps, floor={floor_bps}bps, target={target_bps}bps, epoch={epoch_duration_sec}s)"
            ),
            Self::SetLaunchProfile {
                profile,
                genesis_supply,
            } => match genesis_supply {
                Some(g) => format!("SetLaunchProfile({}, genesis_supply={g})", profile.as_str()),
                None => format!("SetLaunchProfile({})", profile.as_str()),
            },
            Self::SetFeature { feature, enabled } => {
                format!("SetFeature({}={})", feature.as_str(), enabled)
            }
            Self::SetTransferLimits { limits } => {
                format!("SetTransferLimits({})", limits.summary())
            }
            Self::SetAuthority { authority } => match authority {
                Some(a) => format!("SetAuthority({})", a.summary()),
                None => "SetAuthority(removed)".to_string(),
            },
            Self::SetGamePolicy { asset_id, policy } => match policy {
                Some(p) => format!("SetGamePolicy({asset_id}: {})", p.summary()),
                None => format!("SetGamePolicy({asset_id}: removed)"),
            },
            Self::SetHolderRewardCorridor { corridor } => match corridor {
                Some(c) => format!("SetHolderRewardCorridor({})", c.summary()),
                None => "SetHolderRewardCorridor(removed)".to_string(),
            },
            Self::SetNativeHolderRewardPolicy { policy } => match policy {
                Some(p) => format!("SetNativeHolderRewardPolicy({})", p.summary()),
                None => "SetNativeHolderRewardPolicy(removed)".to_string(),
            },
            Self::BatchUpdate(updates) => {
                format!("BatchUpdate({} items)", updates.len())
            }
        }
    }
}

/// Entrée d'historique pour un changement de config.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigHistoryEntry {
    /// Block ID où le changement a été appliqué
    pub block_id: String,

    /// Timestamp du changement
    pub timestamp: i64,

    /// Type de mise à jour appliquée
    pub update: ConfigUpdate,

    /// Config résultante après application
    pub resulting_config: RuntimeConfig,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Le mode restreint part **ouvert** et se ferme par un update explicite.
    ///
    /// Le défaut compte : un défaut à `true` basculerait en boucle fermée tout
    /// déploiement existant au premier redémarrage, sans décision de l'opérateur.
    #[test]
    fn restricted_mode_defaults_open_and_round_trips() {
        let base = RuntimeConfig::default();
        println!("défaut restricted_mode = {}", base.restricted_mode);
        assert!(!base.restricted_mode, "le défaut doit être ouvert");

        let closed = base
            .apply_update(
                &ConfigUpdate::SetRestrictedMode { enabled: true },
                "block-restricted-on",
                1_700_000_000_000,
            )
            .unwrap();
        println!(
            "après SetRestrictedMode(true) → restricted_mode={} updated_at_block={}",
            closed.restricted_mode, closed.updated_at_block
        );
        assert!(closed.restricted_mode);
        assert_eq!(closed.updated_at_block, "block-restricted-on");

        let reopened = closed
            .apply_update(
                &ConfigUpdate::SetRestrictedMode { enabled: false },
                "block-restricted-off",
                1_700_000_001_000,
            )
            .unwrap();
        println!(
            "après SetRestrictedMode(false) → restricted_mode={}",
            reopened.restricted_mode
        );
        assert!(!reopened.restricted_mode);

        // Le reste de la config n'est pas touché par le drapeau.
        assert_eq!(reopened.fee_rate_bps, base.fee_rate_bps);
        assert_eq!(reopened.mint_enabled, base.mint_enabled);
    }

    /// La description alimente l'historique de config et les blocs de
    /// gouvernance publics : elle doit nommer le paramètre ET son sens.
    #[test]
    fn restricted_mode_description_is_explicit() {
        let on = ConfigUpdate::SetRestrictedMode { enabled: true }.description();
        let off = ConfigUpdate::SetRestrictedMode { enabled: false }.description();
        println!("description(on)  = {on}");
        println!("description(off) = {off}");
        assert_eq!(on, "SetRestrictedMode(true)");
        assert_eq!(off, "SetRestrictedMode(false)");
    }

    /// Un `restricted_mode` absent du JSON persisté (config écrite avant 2.10)
    /// se relit en mode **ouvert** — pas d'échec de désérialisation, pas de
    /// bascule silencieuse en boucle fermée.
    #[test]
    fn legacy_config_without_the_field_deserializes_open() {
        let legacy = serde_json::json!({
            "fee_rate_bps": 300,
            "base_fee": "0.0000001",
            "coordinator_fee_bps": 6700,
            "treasury_fee_bps": 3300,
            "min_pow_bits": 8,
            "max_mint_per_block": 1_000_000,
            "mint_enabled": true,
            "burn_rate_bps": 0,
            "dynamic_fee_enabled": false,
            "target_tps": 100,
            "max_fee_multiplier": 5.0,
            "updated_at_block": "",
            "updated_at_timestamp": 0
        });
        let parsed: RuntimeConfig = serde_json::from_value(legacy).expect("config legacy lisible");
        println!(
            "config pré-2.10 relue → restricted_mode={}",
            parsed.restricted_mode
        );
        assert!(!parsed.restricted_mode);
        assert_eq!(parsed.fee_rate_bps, 300);
    }

    /// 0.35.0 A2 — une config persistée avant le profil se relit en `open`, avec
    /// les interrupteurs par défaut : `fiat_onramp` et `fungible_market` restent
    /// allumés (ils existaient), le reste est éteint. Justifie de ne pas bumper
    /// `CURRENT_VER`.
    #[test]
    fn legacy_config_reads_open_profile_with_default_features() {
        let legacy = serde_json::json!({
            "fee_rate_bps": 300, "base_fee": "0.0000001", "coordinator_fee_bps": 6700,
            "treasury_fee_bps": 3300, "min_pow_bits": 8, "max_mint_per_block": 1_000_000,
            "mint_enabled": true, "burn_rate_bps": 0, "dynamic_fee_enabled": false,
            "target_tps": 100, "max_fee_multiplier": 5.0,
            "updated_at_block": "", "updated_at_timestamp": 0
        });
        let parsed: RuntimeConfig = serde_json::from_value(legacy).unwrap();
        println!(
            "legacy → profile={} features={:?}",
            parsed.launch_profile.as_str(),
            parsed.features
        );
        assert_eq!(parsed.launch_profile, crate::LaunchProfile::Open);
        assert!(parsed.features.fiat_onramp && parsed.features.fungible_market);
        assert!(!parsed.features.market_pools && !parsed.features.game_settlement);
    }

    /// 0.35.0 A2 — entrer en `closed_loop` éteint d'office ce qu'il interdit,
    /// sans toucher aux interrupteurs permis.
    #[test]
    fn entering_closed_loop_turns_forbidden_features_off() {
        let mut start = RuntimeConfig::default();
        start.features.game_settlement = true;
        let out = start
            .apply_update(
                &ConfigUpdate::SetLaunchProfile {
                    profile: crate::LaunchProfile::ClosedLoop,
                    genesis_supply: None,
                },
                "b1",
                1,
            )
            .unwrap();
        println!("after entering closed_loop: {:?}", out.features);
        assert_eq!(out.launch_profile, crate::LaunchProfile::ClosedLoop);
        assert!(!out.features.fiat_onramp, "on-ramp forced off");
        assert!(!out.features.fungible_market, "fungible market forced off");
        assert!(out.features.game_settlement, "a permitted switch is left alone");
        assert_eq!(out.closed_loop_violation(), None);
    }

    /// 0.35.0 A2 — sous `closed_loop`, aucun chemin d'application ne peut
    /// allumer un interrupteur interdit : ni directement, ni caché dans un batch.
    /// Le quitter d'abord, dans le même batch, est la seule façon — et ce batch
    /// est un desserrage Constitution (45 j), cf. `governance_policy`.
    #[test]
    fn closed_loop_refuses_forbidden_features_on_every_path() {
        let closed = RuntimeConfig::default()
            .apply_update(
                &ConfigUpdate::SetLaunchProfile {
                    profile: crate::LaunchProfile::ClosedLoop,
                    genesis_supply: None,
                },
                "b1",
                1,
            )
            .unwrap();
        let onramp_on = ConfigUpdate::SetFeature {
            feature: crate::Feature::FiatOnramp,
            enabled: true,
        };
        let direct = closed.apply_update(&onramp_on, "b2", 2);
        println!("direct SetFeature(fiat_onramp=true) → {direct:?}");
        assert_eq!(
            direct.unwrap_err(),
            "feature 'fiat_onramp' is forbidden by the closed_loop launch profile"
        );

        let hidden = ConfigUpdate::BatchUpdate(vec![
            ConfigUpdate::SetMintEnabled { enabled: false },
            ConfigUpdate::SetFeature {
                feature: crate::Feature::WeightedVotes,
                enabled: true,
            },
        ]);
        assert!(closed.apply_update(&hidden, "b3", 3).is_err(), "hidden in a batch");
        assert_eq!(
            closed.feature_forbidden_by(&hidden),
            Some(crate::Feature::WeightedVotes),
            "detectable at proposal time"
        );

        let game_on = ConfigUpdate::SetFeature {
            feature: crate::Feature::GameSettlement,
            enabled: true,
        };
        assert!(closed.apply_update(&game_on, "b4", 4).unwrap().features.game_settlement);

        let leave_then_on = ConfigUpdate::BatchUpdate(vec![
            ConfigUpdate::SetLaunchProfile {
                profile: crate::LaunchProfile::Open,
                genesis_supply: None,
            },
            onramp_on.clone(),
        ]);
        let reopened = closed.apply_update(&leave_then_on, "b5", 5).unwrap();
        assert_eq!(reopened.launch_profile, crate::LaunchProfile::Open);
        assert!(reopened.features.fiat_onramp);
    }

    #[test]
    fn test_apply_single_update() {
        let config = RuntimeConfig::default();
        let update = ConfigUpdate::SetFeeRate { bps: 200 };

        let new_config = config
            .apply_update(&update, "block-001", 1234567890)
            .unwrap();

        assert_eq!(new_config.fee_rate_bps, 200);
        assert_eq!(new_config.updated_at_block, "block-001");
    }

    #[test]
    fn test_apply_batch_update() {
        let config = RuntimeConfig::default();
        let update = ConfigUpdate::BatchUpdate(vec![
            ConfigUpdate::SetFeeRate { bps: 150 },
            ConfigUpdate::SetMintEnabled { enabled: false },
        ]);

        let new_config = config
            .apply_update(&update, "block-002", 1234567890)
            .unwrap();

        assert_eq!(new_config.fee_rate_bps, 150);
        assert!(!new_config.mint_enabled);
    }

    #[test]
    fn test_default_fee_split_is_valid() {
        let config = RuntimeConfig::default();
        assert_eq!(config.coordinator_fee_bps, 6700);
        assert_eq!(config.treasury_fee_bps, 3300);
        assert!(config.validate_fee_split().is_ok());
    }

    #[test]
    fn test_invalid_fee_split() {
        let mut config = RuntimeConfig::default();
        config.coordinator_fee_bps = 5000;
        config.treasury_fee_bps = 3000;
        assert!(config.validate_fee_split().is_err());
    }

    #[test]
    fn test_apply_coordinator_fee_alone_breaks_split() {
        let config = RuntimeConfig::default();
        // Setting coordinator alone makes split invalid (7000 + 3300 != 10000)
        let result = config.apply_update(
            &ConfigUpdate::SetCoordinatorFee { bps: 7000 },
            "block-003",
            100,
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_apply_treasury_fee_alone_breaks_split() {
        let config = RuntimeConfig::default();
        // Setting treasury alone makes split invalid (6700 + 4000 != 10000)
        let result = config.apply_update(
            &ConfigUpdate::SetTreasuryFee { bps: 4000 },
            "block-004",
            100,
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_batch_update_coordinator_and_treasury() {
        let config = RuntimeConfig::default();
        let update = ConfigUpdate::BatchUpdate(vec![
            ConfigUpdate::SetCoordinatorFee { bps: 7000 },
            ConfigUpdate::SetTreasuryFee { bps: 3000 },
        ]);
        let new_config = config.apply_update(&update, "block-005", 100).unwrap();
        assert_eq!(new_config.coordinator_fee_bps, 7000);
        assert_eq!(new_config.treasury_fee_bps, 3000);
    }

    #[test]
    fn test_apply_set_fee_tiers() {
        let config = RuntimeConfig::default();
        let tiers = vec![
            FeeTier {
                up_to: Some("100".into()),
                ratio: "0.03".into(),
            },
            FeeTier {
                up_to: None,
                ratio: "0.01".into(),
            },
        ];
        let update = ConfigUpdate::SetFeeTiers {
            tiers: tiers.clone(),
        };
        let new_config = config.apply_update(&update, "block-t1", 100).unwrap();

        assert_eq!(new_config.fee_tiers.len(), 2);
        assert_eq!(new_config.fee_tiers[0].ratio, "0.03");
        assert_eq!(new_config.fee_tiers[1].up_to, None);

        // ClearFeeTiers
        let cleared = new_config
            .apply_update(&ConfigUpdate::ClearFeeTiers, "block-t2", 200)
            .unwrap();
        assert!(cleared.fee_tiers.is_empty());
    }

    #[test]
    fn test_apply_set_fee_distribution() {
        let config = RuntimeConfig::default();
        let update = ConfigUpdate::SetFeeDistribution {
            beneficiaries: vec![
                crate::FeeBeneficiary {
                    role: "coordinator".into(),
                    percent_bps: 5000,
                    address: None,
                },
                crate::FeeBeneficiary {
                    role: "client".into(),
                    percent_bps: 3000,
                    address: Some("cli_addr".into()),
                },
                crate::FeeBeneficiary {
                    role: "treasury".into(),
                    percent_bps: 2000,
                    address: None,
                },
            ],
        };
        let new_config = config.apply_update(&update, "block-fd", 300).unwrap();

        let dist = new_config.fee_distribution.expect("should be Some");
        assert_eq!(dist.beneficiaries.len(), 3);
        assert_eq!(dist.beneficiaries[1].percent_bps, 3000);
    }

    #[test]
    fn test_apply_set_mint_fee() {
        let config = RuntimeConfig::default();
        let update = ConfigUpdate::SetMintFee {
            base: Some("0.5".into()),
            ratio: Some("0.01".into()),
        };
        let new_config = config.apply_update(&update, "block-mf", 400).unwrap();

        assert_eq!(new_config.mint_fee_base, Some("0.5".into()));
        assert_eq!(new_config.mint_fee_ratio, Some("0.01".into()));
    }

    #[test]
    fn test_apply_set_token_creation_fee() {
        let config = RuntimeConfig::default();
        let update = ConfigUpdate::SetTokenCreationFee {
            fee: Some("100".into()),
        };
        let new_config = config.apply_update(&update, "block-tcf", 500).unwrap();

        assert_eq!(new_config.token_creation_fee, Some("100".into()));
    }

    #[test]
    fn test_apply_set_nft_mint_fee() {
        let config = RuntimeConfig::default();
        let update = ConfigUpdate::SetNftMintFee {
            fee: Some("0.5".into()),
        };
        let new_config = config.apply_update(&update, "block-nmf", 600).unwrap();

        assert_eq!(new_config.nft_mint_fee, Some("0.5".into()));
    }

    #[test]
    fn test_apply_set_nft_fee_exempt_types() {
        let config = RuntimeConfig::default();
        let update = ConfigUpdate::SetNftFeeExemptTypes {
            types: vec!["cube".into(), "reward".into()],
        };
        let new_config = config.apply_update(&update, "block-nfe", 700).unwrap();

        assert_eq!(new_config.nft_fee_exempt_types.len(), 2);
        assert!(
            new_config
                .nft_fee_exempt_types
                .contains(&"cube".to_string())
        );
        assert!(
            new_config
                .nft_fee_exempt_types
                .contains(&"reward".to_string())
        );
    }

    // ═══════════════════════════════════════════════════════════════════════
    // Fee tiers validation
    // ═══════════════════════════════════════════════════════════════════════

    #[test]
    fn test_validate_fee_tiers_valid() {
        let tiers = vec![
            FeeTier {
                up_to: Some("100".into()),
                ratio: "0.03".into(),
            },
            FeeTier {
                up_to: Some("10000".into()),
                ratio: "0.015".into(),
            },
            FeeTier {
                up_to: None,
                ratio: "0.005".into(),
            },
        ];
        assert!(validate_fee_tiers(&tiers).is_ok());
    }

    #[test]
    fn test_validate_fee_tiers_empty() {
        assert!(validate_fee_tiers(&[]).is_err());
    }

    #[test]
    fn test_validate_fee_tiers_no_catchall() {
        let tiers = vec![FeeTier {
            up_to: Some("100".into()),
            ratio: "0.03".into(),
        }];
        assert!(validate_fee_tiers(&tiers).is_err());
    }

    #[test]
    fn test_validate_fee_tiers_unordered() {
        let tiers = vec![
            FeeTier {
                up_to: Some("10000".into()),
                ratio: "0.03".into(),
            },
            FeeTier {
                up_to: Some("100".into()),
                ratio: "0.015".into(),
            },
            FeeTier {
                up_to: None,
                ratio: "0.005".into(),
            },
        ];
        assert!(validate_fee_tiers(&tiers).is_err());
    }

    #[test]
    fn test_validate_fee_tiers_negative_ratio() {
        let tiers = vec![FeeTier {
            up_to: None,
            ratio: "-0.01".into(),
        }];
        assert!(validate_fee_tiers(&tiers).is_err());
    }

    #[test]
    fn test_validate_fee_tiers_invalid_decimal() {
        let tiers = vec![
            FeeTier {
                up_to: Some("abc".into()),
                ratio: "0.01".into(),
            },
            FeeTier {
                up_to: None,
                ratio: "0.005".into(),
            },
        ];
        assert!(validate_fee_tiers(&tiers).is_err());
    }

    #[test]
    fn test_set_fee_tiers_rejected_if_invalid() {
        let config = RuntimeConfig::default();
        let bad_tiers = vec![
            FeeTier {
                up_to: Some("100".into()),
                ratio: "0.03".into(),
            },
            // Missing catch-all
        ];
        let result = config.apply_update(
            &ConfigUpdate::SetFeeTiers { tiers: bad_tiers },
            "block-bad",
            100,
        );
        assert!(result.is_err());
    }

    // ═══════════════════════════════════════════════════════════════════════
    // validate_fee_config coherence
    // ═══════════════════════════════════════════════════════════════════════

    #[test]
    fn test_validate_fee_config_default_ok() {
        let config = RuntimeConfig::default();
        assert!(config.validate_fee_config().is_ok());
    }

    #[test]
    fn test_validate_fee_config_with_valid_distribution() {
        let mut config = RuntimeConfig::default();
        config.fee_distribution = Some(crate::FeeDistributionConfig::new(7000, 3000));
        assert!(config.validate_fee_config().is_ok());
    }

    #[test]
    fn test_validate_fee_config_with_invalid_distribution() {
        let mut config = RuntimeConfig::default();
        // Bypass eager validation by setting directly
        config.fee_distribution = Some(crate::FeeDistributionConfig::new(6000, 5000));
        assert!(config.validate_fee_config().is_err());
    }

    #[test]
    fn test_set_fee_distribution_invalid_rejected() {
        let config = RuntimeConfig::default();
        let result = config.apply_update(
            &ConfigUpdate::SetFeeDistribution {
                beneficiaries: vec![
                    crate::FeeBeneficiary {
                        role: "coordinator".into(),
                        percent_bps: 6000,
                        address: None,
                    },
                    crate::FeeBeneficiary {
                        role: "treasury".into(),
                        percent_bps: 5000,
                        address: None,
                    },
                ],
            },
            "block-bad",
            100,
        );
        assert!(result.is_err());
    }
    /// 0.40.0 B3 — la politique de récompense du PMS natif est une
    /// rémunération des avoirs : refusée sous `closed_loop` (directement, et à
    /// l'annonce d'une proposition), effacée en y entrant ; ses deux mises à
    /// jour sont au palier Constitution, et le crochet du calendrier les voit.
    #[test]
    fn native_holder_reward_policy_follows_the_launch_profile() {
        let p = crate::HolderRewardPolicy {
            rate_bps: 10,
            period_days: 7,
            period_budget: "100".into(),
            min_lock_amount: "1".into(),
        };
        let set = ConfigUpdate::SetNativeHolderRewardPolicy { policy: Some(p.clone()) };
        let enter = ConfigUpdate::SetLaunchProfile {
            profile: crate::LaunchProfile::ClosedLoop,
            genesis_supply: None,
        };
        let open = RuntimeConfig::default().apply_update(&set, "b1", 1).unwrap();
        println!("open: native policy = {:?}", open.native_holder_rewards);
        assert_eq!(open.native_holder_rewards.as_ref(), Some(&p));

        let closed = open.apply_update(&enter, "b2", 2).unwrap();
        println!("after entering closed_loop: native policy = {:?}", closed.native_holder_rewards);
        assert_eq!(closed.native_holder_rewards, None, "entering closed_loop removes it");

        let refused = closed.apply_update(&set, "b3", 3);
        println!("SetNativeHolderRewardPolicy under closed_loop → {refused:?}");
        assert_eq!(
            refused.unwrap_err(),
            "feature 'holder_rewards' is forbidden by the closed_loop launch profile"
        );
        assert_eq!(closed.feature_forbidden_by(&set), Some(crate::Feature::HolderRewards));
        // Un corridor reste posable sous closed_loop (inerte sans politique).
        let corridor = ConfigUpdate::SetHolderRewardCorridor {
            corridor: Some(crate::HolderRewardCorridor {
                max_rate_bps: 100,
                max_budget_supply_bps: 10,
                min_period_days: 1,
                max_period_days: 30,
            }),
        };
        assert!(closed.apply_update(&corridor, "b4", 4).is_ok());

        for u in [&set, &corridor] {
            println!("{} → tier {:?}", u.description(), crate::min_tier(u));
            assert_eq!(crate::min_tier(u), crate::GovernanceTier::Constitution);
        }
        let mut needs = RuntimeConfig::default();
        assert!(!needs.needs_chain_day());
        needs.holder_rewards_corridor = Some(crate::HolderRewardCorridor {
            max_rate_bps: 1,
            max_budget_supply_bps: 1,
            min_period_days: 1,
            max_period_days: 1,
        });
        assert!(needs.needs_chain_day(), "a corridor needs DAG days");
        assert!(open.needs_chain_day(), "a native policy needs DAG days");
    }
}
