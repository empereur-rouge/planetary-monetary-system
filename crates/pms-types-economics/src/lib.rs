use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

// ═══════════════════════════════════════════════════════════════════════════
// Gas Pool — per-ledger anti-spam deposit
// ═══════════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GasPool {
    pub ledger_id: String,
    /// Current PMS balance available in pool
    pub balance: Decimal,
    /// Lifetime gas consumed by transactions
    pub total_consumed: Decimal,
    /// Lifetime PMS deposited into pool
    pub total_deposited: Decimal,
    /// Unix timestamp (ms) when pool was created
    pub created_at: i64,
}

impl GasPool {
    pub fn new(ledger_id: String, now_ms: i64) -> Self {
        Self {
            ledger_id,
            balance: Decimal::ZERO,
            total_consumed: Decimal::ZERO,
            total_deposited: Decimal::ZERO,
            created_at: now_ms,
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════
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
mod tests {
    use super::*;

    #[test]
    fn gas_pool_new_has_zero_balance() {
        let pool = GasPool::new("test".into(), 1000);
        assert_eq!(pool.balance, Decimal::ZERO);
        assert_eq!(pool.total_consumed, Decimal::ZERO);
        assert_eq!(pool.total_deposited, Decimal::ZERO);
        assert_eq!(pool.ledger_id, "test");
        assert_eq!(pool.created_at, 1000);
    }

    #[test]
    fn gas_pool_serialization_roundtrip() {
        let pool = GasPool::new("eden".into(), 42);
        let json = serde_json::to_string(&pool).unwrap();
        let parsed: GasPool = serde_json::from_str(&json).unwrap();
        assert_eq!(pool, parsed);
    }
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
        println!("  disponible={} retirable={} à_régler={}", p.available(), p.withdrawable(), p.settleable());
        assert_eq!(p.available(), dec(10), "la franchise paie du gaz dès la création");
        assert_eq!(p.withdrawable(), Decimal::ZERO, "INVARIANT I4 : la franchise n'est JAMAIS retirable");

        p.deposited += dec(100);
        println!("--- après dépôt réel de 100 ---");
        println!("  disponible={} retirable={}", p.available(), p.withdrawable());
        assert_eq!(p.available(), dec(110));
        assert_eq!(p.withdrawable(), dec(100), "seuls les dépôts sont retirables");

        // Consommation de 6 : entièrement absorbée par la franchise.
        p.consumed += dec(6);
        println!("--- après consommation de 6 (franchise d'abord) ---");
        println!("  disponible={} retirable={} à_régler={}", p.available(), p.withdrawable(), p.settleable());
        assert_eq!(p.available(), dec(104));
        assert_eq!(p.withdrawable(), dec(100), "l'argent réel du créateur est intact");
        assert_eq!(p.settleable(), Decimal::ZERO, "rien à brûler : la franchise n'a pas de contrepartie UTXO");

        // Consommation cumulée de 30 : 10 de franchise + 20 de dépôts.
        p.consumed = dec(30);
        println!("--- après consommation cumulée de 30 (10 franchise + 20 dépôts) ---");
        println!("  disponible={} retirable={} à_régler={}", p.available(), p.withdrawable(), p.settleable());
        assert_eq!(p.available(), dec(80));
        assert_eq!(p.withdrawable(), dec(80), "20 de dépôts consommés → 80 retirables");
        assert_eq!(p.settleable(), dec(20), "20 à brûler depuis la réserve");

        // Règlement de 20 : la dette est purgée, le retirable NE bouge PAS.
        let withdrawable_before = p.withdrawable();
        p.settled = dec(20);
        println!("--- après règlement de 20 ---");
        println!("  disponible={} retirable={} à_régler={}", p.available(), p.withdrawable(), p.settleable());
        assert_eq!(p.settleable(), Decimal::ZERO);
        assert_eq!(
            p.withdrawable(), withdrawable_before,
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
            consumed: dec(40), // 40 déjà consommés par les utilisateurs…
            settled: Decimal::ZERO, // …mais pas encore brûlés depuis la réserve.
            version: 0,
            created_at: 0,
        };
        let naive_on_settled = p.deposited - p.settled;
        println!("--- fenêtre entre deux règlements ---");
        println!("  déposé=100 consommé=40 réglé=0");
        println!("  retirable (correct, sur `consumed`) = {}", p.withdrawable());
        println!("  retirable (BUG, sur `settled`)      = {naive_on_settled}");
        assert_eq!(p.withdrawable(), dec(60), "seuls 60 restent au créateur");
        assert_eq!(naive_on_settled, dec(100), "témoin : le calcul sur `settled` laisserait tout retirer");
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
            created_at: 0,
        };
        println!("  disponible={} retirable={} à_régler={}", p.available(), p.withdrawable(), p.settleable());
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
