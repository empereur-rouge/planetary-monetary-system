use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

// ═══════════════════════════════════════════════════════════════════════════
// Sponsor Pool// ═══════════════════════════════════════════════════════════════════════════
// Sponsor Pool — réserve de gaz adossée, par ASSET (protocole 2.9)
// ═══════════════════════════════════════════════════════════════════════════

/// Réserve de PMS d'un asset custom, approvisionnée par son émetteur pour payer
/// le gaz de ses utilisateurs (`pms-spec-gas-sponsorship.md` §4).
///
/// # Pourquoi des compteurs et pas un solde unique
///
/// La consommation ne dépense PAS d'UTXO : si chaque transaction sponsorisée
/// dépensait un UTXO de la réserve, l'adresse du pool deviendrait un point chaud
/// (un consommé + un change créé par transaction) et deux transactions
/// concurrentes du même token se disputeraient le même UTXO — sérialisation
/// rédhibitoire sur un moteur à 10k TPS. Le moteur résout déjà ce problème pour
/// les frais (`FeePool` accumule en RAM, réglé périodiquement en UN bloc) ; on
/// applique la même forme : **consommation = incrément de compteur, règlement =
/// burn consolidé périodique**.
///
/// D'où quatre cumuls monotones plutôt qu'un solde : `deposited` et `franchise`
/// montent aux crédits, `consumed` monte à l'usage, `settled` suit ce qui a
/// réellement été brûlé depuis les UTXOs de la réserve.
/// Pourquoi un débit sponsorisé est refusé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SponsorChargeError {
    /// La réserve ne couvre pas le frais.
    PoolExhausted,
    /// Le plafond de dépense sur 24 h glissantes est atteint. La réserve a
    /// encore du fonds — c'est un garde-fou de l'émetteur, pas un épuisement.
    DailyCapReached,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SponsorPool {
    /// Asset sponsorisé : `asset_id` d'un token OU `"collection:class"` d'une
    /// classe SFT. Le pool est PAR CLASSE (cf. spec §13.2).
    pub asset_id: String,
    /// Cumul des dépôts RÉELS (PMS effectivement verrouillés sur l'adresse de
    /// réserve). Seule part retirable.
    pub deposited: Decimal,
    /// Crédit offert par le réseau à la création de l'asset (franchise
    /// d'amorçage). **Jamais retirable** — sinon créer un token puis retirer la
    /// franchise serait un faucet.
    pub franchise: Decimal,
    /// Cumul consommé, franchise ET dépôts confondus. Consomme la franchise
    /// d'abord : l'argent réel du créateur est préservé le plus longtemps possible.
    pub consumed: Decimal,
    /// Cumul déjà brûlé depuis les UTXOs de la réserve par le règlement
    /// périodique. Toujours `≤ consumed` — l'écart est la dette de burn.
    pub settled: Decimal,
    /// Compteur monotone anti-rejeu des retraits (protocole 2.9 §5.2).
    pub version: u64,
    /// Début (ms) de la fenêtre glissante de 24 h du plafond journalier.
    ///
    /// **Durable, contrairement au quota par adresse** : `daily_cap_pms` borne
    /// une somme d'ARGENT, il ne doit pas se réinitialiser à chaque redémarrage —
    /// sinon un attaquant relance la dépense en provoquant un restart. Le quota
    /// par adresse, lui, borne un NOMBRE de transactions et peut vivre en RAM.
    #[serde(default)]
    pub window_start_ms: i64,
    /// Dépense sponsorisée cumulée dans la fenêtre courante.
    #[serde(default)]
    pub window_spent: Decimal,
    /// Timestamp Unix (ms) de création du pool.
    pub created_at: i64,
}

impl SponsorPool {
    /// Pool vide pour un asset, sans franchise. Utiliser [`Self::with_franchise`]
    /// à la création d'un asset.
    pub fn new(asset_id: String, now_ms: i64) -> Self {
        Self {
            asset_id,
            deposited: Decimal::ZERO,
            franchise: Decimal::ZERO,
            consumed: Decimal::ZERO,
            settled: Decimal::ZERO,
            version: 0,
            window_start_ms: now_ms,
            window_spent: Decimal::ZERO,
            created_at: now_ms,
        }
    }

    /// Pool créé avec la franchise d'amorçage du réseau.
    pub fn with_franchise(asset_id: String, franchise: Decimal, now_ms: i64) -> Self {
        Self {
            franchise: franchise.max(Decimal::ZERO),
            ..Self::new(asset_id, now_ms)
        }
    }

    /// Ce qui peut encore payer du gaz : franchise + dépôts − consommé.
    pub fn available(&self) -> Decimal {
        (self.franchise + self.deposited - self.consumed).max(Decimal::ZERO)
    }

    /// Ce que le créateur peut retirer.
    ///
    /// **Calculé sur `consumed`, JAMAIS sur `settled`** — c'est l'invariant qui
    /// empêche le vol. Si le retrait était plafonné sur `deposited − settled`, le
    /// créateur pourrait retirer, dans la fenêtre entre deux règlements, du PMS
    /// déjà consommé par ses utilisateurs : le réseau aurait rendu le service
    /// sans être payé.
    ///
    /// La franchise n'y entre jamais : seule la part de `consumed` qui dépasse la
    /// franchise mord sur les dépôts.
    pub fn withdrawable(&self) -> Decimal {
        let consumed_from_deposits = (self.consumed - self.franchise).max(Decimal::ZERO);
        (self.deposited - consumed_from_deposits).max(Decimal::ZERO)
    }

    /// Durée de la fenêtre du plafond journalier : 24 h en millisecondes.
    pub const DAILY_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;

    /// Débite le pool d'un frais sponsorisé, en faisant respecter le plafond
    /// journalier de l'émetteur.
    ///
    /// # Pourquoi ce garde n'est pas optionnel
    ///
    /// Sans lui, un attaquant détenant une seule unité d'un token sponsorisé
    /// enchaîne les transferts jusqu'à vider la réserve de son émetteur. C'est
    /// le problème classique des paymasters ERC-4337 : sponsoriser sans plafond,
    /// c'est offrir un DoS financier. Le plafond ne l'empêche pas de nuire — il
    /// borne la perte à une journée de budget.
    ///
    /// La fenêtre est **glissante par remise à zéro** : dès que 24 h se sont
    /// écoulées depuis son début, elle repart. Volontairement plus simple qu'une
    /// vraie fenêtre glissante (qui exigerait de retenir l'historique horodaté de
    /// chaque dépense) : le pire cas est une dépense de 2×cap à cheval sur deux
    /// fenêtres, ce qui borne toujours la perte.
    ///
    /// Renvoie `Err` si le plafond est atteint — l'appelant REFUSE alors la
    /// transaction plutôt que de la laisser passer gratuitement.
    pub fn try_charge(
        &mut self,
        fee: Decimal,
        now_ms: i64,
        daily_cap: Option<Decimal>,
    ) -> Result<(), SponsorChargeError> {
        if self.available() < fee {
            return Err(SponsorChargeError::PoolExhausted);
        }
        if let Some(cap) = daily_cap {
            // Fenêtre expirée (ou horloge revenue en arrière) → on repart.
            if now_ms.saturating_sub(self.window_start_ms) >= Self::DAILY_WINDOW_MS
                || now_ms < self.window_start_ms
            {
                self.window_start_ms = now_ms;
                self.window_spent = Decimal::ZERO;
            }
            if self.window_spent + fee > cap {
                return Err(SponsorChargeError::DailyCapReached);
            }
            self.window_spent += fee;
        }
        self.consumed += fee;
        Ok(())
    }

    /// Dette de burn : part de `consumed` imputable aux DÉPÔTS et pas encore
    /// brûlée depuis la réserve. C'est le montant que le règlement périodique
    /// doit détruire.
    ///
    /// Volontairement PAS `consumed − settled` : la part consommée sur la
    /// franchise n'a aucune contrepartie UTXO (c'est une subvention nette du
    /// réseau), donc il n'y a rien à brûler pour elle et cet écart-là ne se
    /// referme jamais. Un accesseur qui l'exposerait ferait croire à une dette
    /// permanente et pousserait le règlement à brûler des UTXOs qui n'existent
    /// pas.
    pub fn settleable(&self) -> Decimal {
        let consumed_from_deposits = (self.consumed - self.franchise).max(Decimal::ZERO);
        (consumed_from_deposits - self.settled).max(Decimal::ZERO)
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Fee Burn — deflationary mechanism
// ═══════════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeeBurnResult {
    /// Amount permanently removed from circulation
    pub burned: Decimal,
    /// Amount remaining for distribution (to nodes, treasury, etc.)
    pub distributable: Decimal,
}

// ═══════════════════════════════════════════════════════════════════════════
// Dynamic Fee — congestion multiplier result
// ═══════════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, PartialEq)]
pub struct DynamicFeeInfo {
    /// Current measured TPS
    pub current_tps: f64,
    /// Target TPS threshold
    pub target_tps: u32,
    /// Resulting fee multiplier (>= 1.0)
    pub multiplier: f64,
}

#[cfg(test)]
mod sponsor_pool_tests {
    use super::*;
    use rust_decimal::prelude::FromPrimitive;

    fn dec(n: i64) -> Decimal {
        Decimal::from_i64(n).unwrap()
    }

    /// Scénario complet : franchise offerte, dépôt réel, consommation qui mord
    /// d'abord sur la franchise puis sur les dépôts, règlement partiel.
    #[test]
    fn pool_accounting_walkthrough() {
        let mut p = SponsorPool::with_franchise("edenite".into(), dec(10), 0);
        println!("--- création : franchise 10, aucun dépôt ---");
        println!(
            "  disponible={} retirable={} à_régler={}",
            p.available(),
            p.withdrawable(),
            p.settleable()
        );
        assert_eq!(
            p.available(),
            dec(10),
            "la franchise paie du gaz dès la création"
        );
        assert_eq!(
            p.withdrawable(),
            Decimal::ZERO,
            "INVARIANT I4 : la franchise n'est JAMAIS retirable"
        );

        p.deposited += dec(100);
        println!("--- après dépôt réel de 100 ---");
        println!(
            "  disponible={} retirable={}",
            p.available(),
            p.withdrawable()
        );
        assert_eq!(p.available(), dec(110));
        assert_eq!(
            p.withdrawable(),
            dec(100),
            "seuls les dépôts sont retirables"
        );

        // Consommation de 6 : entièrement absorbée par la franchise.
        p.consumed += dec(6);
        println!("--- après consommation de 6 (franchise d'abord) ---");
        println!(
            "  disponible={} retirable={} à_régler={}",
            p.available(),
            p.withdrawable(),
            p.settleable()
        );
        assert_eq!(p.available(), dec(104));
        assert_eq!(
            p.withdrawable(),
            dec(100),
            "l'argent réel du créateur est intact"
        );
        assert_eq!(
            p.settleable(),
            Decimal::ZERO,
            "rien à brûler : la franchise n'a pas de contrepartie UTXO"
        );

        // Consommation cumulée de 30 : 10 de franchise + 20 de dépôts.
        p.consumed = dec(30);
        println!("--- après consommation cumulée de 30 (10 franchise + 20 dépôts) ---");
        println!(
            "  disponible={} retirable={} à_régler={}",
            p.available(),
            p.withdrawable(),
            p.settleable()
        );
        assert_eq!(p.available(), dec(80));
        assert_eq!(
            p.withdrawable(),
            dec(80),
            "20 de dépôts consommés → 80 retirables"
        );
        assert_eq!(p.settleable(), dec(20), "20 à brûler depuis la réserve");

        // Règlement de 20 : la dette est purgée, le retirable NE bouge PAS.
        let withdrawable_before = p.withdrawable();
        p.settled = dec(20);
        println!("--- après règlement de 20 ---");
        println!(
            "  disponible={} retirable={} à_régler={}",
            p.available(),
            p.withdrawable(),
            p.settleable()
        );
        assert_eq!(p.settleable(), Decimal::ZERO);
        assert_eq!(
            p.withdrawable(),
            withdrawable_before,
            "le règlement ne libère PAS de retirable : il ne fait que solder une dette déjà décomptée"
        );
    }

    /// INVARIANT I3 — le retrait se calcule sur `consumed`, jamais sur `settled`.
    /// C'est ce qui empêche le créateur de retirer, entre deux règlements, du PMS
    /// que ses utilisateurs ont déjà dépensé.
    #[test]
    fn withdrawable_uses_consumed_not_settled() {
        let p = SponsorPool {
            asset_id: "edenite".into(),
            deposited: dec(100),
            franchise: Decimal::ZERO,
            consumed: dec(40),      // 40 déjà consommés par les utilisateurs…
            settled: Decimal::ZERO, // …mais pas encore brûlés depuis la réserve.
            version: 0,
            window_start_ms: 0,
            window_spent: Decimal::ZERO,
            created_at: 0,
        };
        let naive_on_settled = p.deposited - p.settled;
        println!("--- fenêtre entre deux règlements ---");
        println!("  déposé=100 consommé=40 réglé=0");
        println!(
            "  retirable (correct, sur `consumed`) = {}",
            p.withdrawable()
        );
        println!("  retirable (BUG, sur `settled`)      = {naive_on_settled}");
        assert_eq!(p.withdrawable(), dec(60), "seuls 60 restent au créateur");
        assert_eq!(
            naive_on_settled,
            dec(100),
            "témoin : le calcul sur `settled` laisserait tout retirer"
        );
    }

    /// Une consommation qui dépasse tout ne rend jamais un solde négatif — les
    /// soldes dérivés sont des montants, pas des différences signées.
    #[test]
    fn derived_balances_never_go_negative() {
        let p = SponsorPool {
            asset_id: "x".into(),
            deposited: dec(5),
            franchise: dec(2),
            consumed: dec(99),
            settled: dec(99),
            version: 0,
            window_start_ms: 0,
            window_spent: Decimal::ZERO,
            created_at: 0,
        };
        println!(
            "  disponible={} retirable={} à_régler={}",
            p.available(),
            p.withdrawable(),
            p.settleable()
        );
        assert_eq!(p.available(), Decimal::ZERO);
        assert_eq!(p.withdrawable(), Decimal::ZERO);
        assert_eq!(p.settleable(), Decimal::ZERO);
    }

    #[test]
    fn negative_franchise_is_clamped_to_zero() {
        // Une config aberrante ne doit pas créer un pool à franchise négative,
        // qui rendrait `withdrawable` supérieur aux dépôts réels.
        let p = SponsorPool::with_franchise("x".into(), dec(-5), 0);
        println!("  franchise demandée=-5 → franchise={}", p.franchise);
        assert_eq!(p.franchise, Decimal::ZERO);
    }
}

#[cfg(test)]
mod daily_cap_tests {
    use super::*;
    use rust_decimal::prelude::FromPrimitive;

    fn dec(n: i64) -> Decimal {
        Decimal::from_i64(n).unwrap()
    }

    fn funded() -> SponsorPool {
        let mut p = SponsorPool::new("edenite".into(), 0);
        p.deposited = dec(1000);
        p
    }

    /// LE garde qui rend la sponsorisation déployable : sans plafond, un
    /// attaquant détenant une unité du token vide la réserve de l'émetteur.
    #[test]
    fn daily_cap_bounds_the_loss_to_one_day_of_budget() {
        let mut p = funded();
        let cap = Some(dec(10));
        println!("--- plafond journalier = 10 PMS, réserve = 1000 PMS ---");

        // Dépense jusqu'au plafond.
        for i in 1..=10 {
            p.try_charge(dec(1), 0, cap)
                .unwrap_or_else(|e| panic!("charge {i} refusée: {e:?}"));
        }
        println!(
            "  10 × 1 PMS → dépensé_fenêtre={} consommé={}",
            p.window_spent, p.consumed
        );
        assert_eq!(p.window_spent, dec(10));

        // La 11e est refusée — alors que la réserve a encore 990 PMS.
        let err = p.try_charge(dec(1), 0, cap).unwrap_err();
        println!(
            "  11e charge → {err:?} (réserve encore à {})",
            p.available()
        );
        assert_eq!(err, SponsorChargeError::DailyCapReached);
        assert_eq!(p.consumed, dec(10), "une charge refusée ne consomme RIEN");
        assert!(p.available() > dec(900), "la réserve est protégée");
    }

    #[test]
    fn window_resets_after_24h_and_not_before() {
        let mut p = funded();
        let cap = Some(dec(10));
        p.try_charge(dec(10), 0, cap).unwrap();

        // 23h59 : toujours bloqué.
        let almost = SponsorPool::DAILY_WINDOW_MS - 60_000;
        assert_eq!(
            p.try_charge(dec(1), almost, cap).unwrap_err(),
            SponsorChargeError::DailyCapReached,
            "la fenêtre ne s'ouvre pas une minute trop tôt"
        );

        // 24h pile : la fenêtre repart.
        p.try_charge(dec(1), SponsorPool::DAILY_WINDOW_MS, cap)
            .expect("la fenêtre doit repartir à 24 h");
        println!(
            "  après 24 h → dépensé_fenêtre={} consommé={}",
            p.window_spent, p.consumed
        );
        assert_eq!(p.window_spent, dec(1), "la fenêtre est repartie de zéro");
        assert_eq!(
            p.consumed,
            dec(11),
            "le cumul à vie, lui, ne se réinitialise jamais"
        );
    }

    /// Une horloge qui recule (NTP, VM restaurée) ne doit pas geler le pool pour
    /// 24 h — ni permettre de rejouer le budget indéfiniment.
    #[test]
    fn clock_going_backwards_restarts_the_window_rather_than_freezing() {
        let mut p = funded();
        let cap = Some(dec(10));
        p.try_charge(dec(10), 1_000_000, cap).unwrap();
        // L'horloge recule d'une heure.
        p.try_charge(dec(1), 1_000_000 - 3_600_000, cap)
            .expect("un recul d'horloge repart proprement");
        assert_eq!(p.window_spent, dec(1));
    }

    #[test]
    fn without_a_cap_only_the_reserve_limits_spending() {
        let mut p = funded();
        for _ in 0..500 {
            p.try_charge(dec(2), 0, None).expect("pas de plafond");
        }
        println!(
            "  sans plafond : consommé={} disponible={}",
            p.consumed,
            p.available()
        );
        assert_eq!(p.consumed, dec(1000));
        // La réserve, elle, reste une borne dure.
        assert_eq!(
            p.try_charge(dec(1), 0, None).unwrap_err(),
            SponsorChargeError::PoolExhausted
        );
    }

    #[test]
    fn a_refused_charge_mutates_nothing() {
        let mut p = funded();
        let before = p.clone();
        assert!(p.try_charge(dec(5000), 0, None).is_err());
        assert_eq!(p, before, "un refus ne doit laisser AUCUNE trace");

        let cap = Some(dec(1));
        let mut q = funded();
        q.try_charge(dec(1), 0, cap).unwrap();
        let before_q = q.clone();
        assert!(q.try_charge(dec(1), 0, cap).is_err());
        assert_eq!(q, before_q, "un refus de plafond non plus");
    }
}

/// Débit à imputer à une réserve de sponsorisation pour UNE transaction.
///
/// Porte le **dépensier** en plus du montant : sans lui, le quota par adresse
/// serait inapplicable au commit-point, qui est le seul endroit où l'on sait
/// que le bloc va réellement être écrit. Compter au moment de la validation
/// laisserait le compteur avancer pour des blocs finalement rejetés (double
/// spend), et une adresse honnête se retrouverait bloquée par les tentatives
/// ratées d'une autre.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SponsorCharge {
    /// Asset dont la réserve paie.
    pub asset_id: String,
    /// Frais en PMS à débiter.
    pub fee: Decimal,
    /// Identité (`address_identity`) du dépensier, pour le quota par adresse.
    pub spender: String,
}
