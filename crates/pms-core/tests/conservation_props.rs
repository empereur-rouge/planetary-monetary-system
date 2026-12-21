//! Conservation de la valeur par actif, en tests de propriétés (0.38.0 B7f,
//! `docs/SECURITY_B7.md` §1.3) — chemin CLAIR, au VRAI `persist_block`.
//!
//! `proptest` génère des transactions sur trois actifs (PMS natif, `gold`,
//! `silver`) : 1 à 6 inputs mintés pour un émetteur neuf, des montants à 8
//! décimales, un frais natif brûlé de 0 à 50 %, des sorties réparties entre
//! trois destinataires et le rendu. Une sur deux est ensuite altérée :
//! sortie gonflée ou réduite, sortie retirée, sortie déplacée vers un autre
//! actif (dont `copper`, jamais minté), input dupliqué.
//!
//! **La règle (la spécification, écrite ici sans le code du moteur)** : aucune
//! valeur n'est créée. Une transaction est acceptée si et seulement si :
//! - aucun input n'est dupliqué ;
//! - chaque actif d'une sortie figure dans les inputs ;
//! - PMS natif : `Σ sorties ≤ Σ inputs` (la différence est le frais, brûlé) ;
//! - token sans démurrage : `Σ sorties = Σ inputs`.
//!
//! **Ce qui est vérifié sur l'état réel** (UTXO set et supply du moteur) :
//! - acceptée : par actif, la supply baisse exactement du brûlé (zéro pour un
//!   token) ; chaque destinataire et l'émetteur détiennent exactement leurs
//!   sorties ; les inputs sont dépensés ;
//! - refusée : supply inchangée par actif, inputs intacts, destinataires vides.
//!
//! Le test exige aussi que les deux verdicts et chaque altération aient été
//! rencontrés (une propriété jamais mise à l'épreuve ne prouve rien).
//!
//! Run : `cargo test -p pms-core --test conservation_props -- --nocapture`
//! (`PROPTEST_CASES=1000` pour une passe plus longue).

use std::cell::RefCell;
use std::collections::BTreeMap;

use pms_storage::PutResult;
use pms_testkit::{ConsensusEngine, sign_tx_inputs};
use pms_types::{OutputId, PlainPayload, Transaction, TxInput, TxOutput};
use pms_wallet::{SignerBackend, Wallet};
use proptest::prelude::*;
use rust_decimal::Decimal;

/// Actifs du test : `None` = PMS natif. `copper` n'est jamais minté.
const ASSETS: [Option<&str>; 4] = [None, Some("gold"), Some("silver"), Some("copper")];
/// Plus petite unité : 10⁻⁸.
const SCALE: u32 = 8;

fn amount(units: u64) -> String {
    Decimal::new(units as i64, SCALE).normalize().to_string()
}

/// Altération appliquée à la transaction honnête.
#[derive(Clone, Debug)]
enum Perturb {
    None,
    /// Une sortie gonflée de `units`.
    Inflate { idx: usize, units: u64 },
    /// Une sortie réduite de `units` (elle garde au moins une unité).
    Deflate { idx: usize, units: u64 },
    /// Une sortie retirée (s'il en reste au moins une).
    Drop { idx: usize },
    /// Une sortie déplacée vers l'actif `ASSETS[asset]`.
    Relabel { idx: usize, asset: usize },
    /// Le premier input référencé deux fois.
    DuplicateInput,
}

impl Perturb {
    fn kind(&self) -> &'static str {
        match self {
            Perturb::None => "none",
            Perturb::Inflate { .. } => "inflate",
            Perturb::Deflate { .. } => "deflate",
            Perturb::Drop { .. } => "drop",
            Perturb::Relabel { .. } => "relabel",
            Perturb::DuplicateInput => "duplicate-input",
        }
    }
}

#[derive(Clone, Debug)]
struct Case {
    /// (actif parmi natif / gold / silver, montant en unités) de chaque input.
    inputs: Vec<(usize, u64)>,
    /// Aléa des points de coupe qui répartissent chaque actif en sorties.
    cuts: Vec<u64>,
    /// Part du natif brûlée, en millionièmes (0 à 50 %).
    burn_ppm: u64,
    /// Destinataire de chaque sortie : 0..3 = destinataires, 3 = rendu.
    owners: Vec<usize>,
    perturb: Perturb,
}

fn case_strategy() -> impl Strategy<Value = Case> {
    let perturb = prop_oneof![
        4 => Just(Perturb::None),
        1 => (any::<usize>(), 1u64..=10_000_000_000).prop_map(|(idx, units)| Perturb::Inflate { idx, units }),
        1 => (any::<usize>(), 1u64..=10_000_000_000).prop_map(|(idx, units)| Perturb::Deflate { idx, units }),
        1 => any::<usize>().prop_map(|idx| Perturb::Drop { idx }),
        1 => (any::<usize>(), 0usize..4).prop_map(|(idx, asset)| Perturb::Relabel { idx, asset }),
        1 => Just(Perturb::DuplicateInput),
    ];
    (
        prop::collection::vec((0usize..3, 1u64..=1_000_000_000_000), 1..=6),
        prop::collection::vec(any::<u64>(), 9),
        prop_oneof![1 => Just(0u64), 3 => 0u64..=500_000],
        prop::collection::vec(0usize..4, 12),
        perturb,
    )
        .prop_map(|(inputs, cuts, burn_ppm, owners, perturb)| Case { inputs, cuts, burn_ppm, owners, perturb })
}

/// Les sorties honnêtes : par actif des inputs, le total (moins le brûlé pour
/// le natif) coupé en 1 à 3 parts, chacune attribuée à un destinataire ou au
/// rendu. Rend (actif, unités, propriétaire) par sortie.
fn honest_outputs(c: &Case) -> Vec<(usize, u64, usize)> {
    let mut totals: BTreeMap<usize, u64> = BTreeMap::new();
    for (a, u) in &c.inputs {
        *totals.entry(*a).or_default() += u;
    }
    let mut outs = Vec::new();
    let mut cut = c.cuts.iter().copied();
    let mut owner = c.owners.iter().copied().cycle();
    for (asset, total) in totals {
        let spend = if asset == 0 { total - total * c.burn_ppm / 1_000_000 } else { total };
        let parts = 1 + (cut.next().unwrap_or(0) % 3) as usize;
        let mut points: Vec<u64> = (1..parts).map(|_| cut.next().unwrap_or(0) % spend).filter(|p| *p > 0).collect();
        points.sort_unstable();
        points.dedup();
        let mut prev = 0;
        for p in points.into_iter().chain(std::iter::once(spend)) {
            outs.push((asset, p - prev, owner.next().unwrap()));
            prev = p;
        }
    }
    outs
}

/// La spécification : la transaction (inputs, sorties) est-elle acceptable ?
fn spec_accepts(inputs: &[(usize, u64)], outputs: &[(usize, u64, usize)], duplicated: bool) -> bool {
    if duplicated || outputs.is_empty() {
        return false;
    }
    let sum = |it: &mut dyn Iterator<Item = (usize, u64)>| {
        let mut m: BTreeMap<usize, u128> = BTreeMap::new();
        for (a, u) in it {
            *m.entry(a).or_default() += u as u128;
        }
        m
    };
    let ins = sum(&mut inputs.iter().copied());
    let outs = sum(&mut outputs.iter().map(|(a, u, _)| (*a, *u)));
    if outs.keys().any(|a| !ins.contains_key(a)) {
        return false;
    }
    ins.iter().all(|(a, i)| {
        let o = outs.get(a).copied().unwrap_or(0);
        if *a == 0 { o <= *i } else { o == *i }
    })
}

/// Verdicts par altération : (acceptés, refusés).
type Verdicts = BTreeMap<&'static str, (u32, u32)>;

/// Un cas au vrai `persist_block`. Rend le verdict obtenu (accepté ?).
async fn run_case(e: &mut ConsensusEngine, c: &Case, n: u64) -> Result<bool, String> {
    let seed = |role: u8| {
        let mut s = [role; 32];
        s[..8].copy_from_slice(&n.to_le_bytes());
        s
    };
    let sender = Wallet::from_seed(&seed(0xA0), None).unwrap();
    let sender_addr = sender.get_address("8e");
    let recipients: Vec<String> =
        (0..3).map(|i| Wallet::from_seed(&seed(0xB0 + i), None).unwrap().get_address("8e")).collect();
    let owner_addr = |o: usize| if o == 3 { sender_addr.clone() } else { recipients[o].clone() };

    // Inputs : un Mint du Coordinator vers l'émetteur.
    let mint: Vec<TxOutput> = c
        .inputs
        .iter()
        .map(|(a, u)| TxOutput::new(sender_addr.clone(), amount(*u), ASSETS[*a].map(String::from)))
        .collect();
    let (r, mint_id) = e.persist(PlainPayload::Mint { outputs: mint, claim: None }).await.map_err(|e| e.to_string())?;
    if !matches!(r, PutResult::Inserted) {
        return Err(format!("fixture mint refused: {r:?}"));
    }
    let inputs: Vec<OutputId> =
        (0..c.inputs.len() as u32).map(|index| OutputId { txid: mint_id.clone(), index }).collect();

    // Sorties honnêtes, puis l'altération.
    let mut outs = honest_outputs(c);
    let mut duplicated = false;
    let len = outs.len();
    match c.perturb {
        Perturb::None => {}
        Perturb::Inflate { idx, units } => outs[idx % len].1 += units,
        Perturb::Deflate { idx, units } => {
            let o = &mut outs[idx % len];
            o.1 -= units.min(o.1 - 1);
        }
        Perturb::Drop { idx } => {
            if len > 1 {
                outs.remove(idx % len);
            }
        }
        Perturb::Relabel { idx, asset } => outs[idx % len].0 = asset,
        Perturb::DuplicateInput => duplicated = true,
    }
    let expected = spec_accepts(&c.inputs, &outs, duplicated);

    let mut tx_inputs: Vec<TxInput> = inputs.iter().map(|o| TxInput { out: o.clone() }).collect();
    if duplicated {
        tx_inputs.push(tx_inputs[0].clone());
    }
    let tx = Transaction {
        inputs: tx_inputs,
        outputs: outs.iter().map(|(a, u, o)| TxOutput::new(owner_addr(*o), amount(*u), ASSETS[*a].map(String::from))).collect(),
        fee: "0".into(),
        unlocks: vec![],
    };
    let tx = sign_tx_inputs(&sender, &tx, &e.meta.network_id);

    let mut before = Vec::new();
    for a in ASSETS {
        before.push(e.adapter.circulating_supply_by_asset(a).await.0);
    }
    let (verdict, _) = e.persist(PlainPayload::TxUtxo(tx)).await.map_err(|e| e.to_string())?;
    let accepted = matches!(verdict, PutResult::Inserted);

    let in_sum = |a: usize| c.inputs.iter().filter(|(x, _)| *x == a).map(|(_, u)| *u).sum::<u64>();
    let out_sum = |a: usize| outs.iter().filter(|(x, _, _)| *x == a).map(|(_, u, _)| *u).sum::<u64>();
    println!(
        "case {n:>3} [{:<15}] in {:?} · out {:?} · burn {} → expected {} · got {}",
        c.perturb.kind(),
        c.inputs.iter().map(|(a, u)| format!("{}:{}", ASSETS[*a].unwrap_or("pms"), amount(*u))).collect::<Vec<_>>(),
        outs.iter().map(|(a, u, o)| format!("{}:{}→{}", ASSETS[*a].unwrap_or("pms"), amount(*u), if *o == 3 { "change".into() } else { format!("r{o}") })).collect::<Vec<_>>(),
        amount(in_sum(0).saturating_sub(out_sum(0))),
        if expected { "accept" } else { "refuse" },
        format!("{verdict:?}"),
    );
    if accepted != expected {
        return Err(format!("verdict {verdict:?} but the rule says accepted={expected}"));
    }

    // L'état réel, par actif.
    for (i, a) in ASSETS.iter().enumerate() {
        let after = e.adapter.circulating_supply_by_asset(*a).await.0;
        let burned = if accepted { Decimal::new((in_sum(i) - out_sum(i)) as i64, SCALE) } else { Decimal::ZERO };
        if after != before[i] - burned {
            return Err(format!("supply of {a:?}: {} → {after}, expected −{burned}", before[i]));
        }
        for (o, addr) in recipients.iter().enumerate() {
            let held = e.adapter.balance_by_address_and_asset(addr, *a).await;
            let want: u64 = if accepted { outs.iter().filter(|(x, _, w)| *x == i && *w == o).map(|(_, u, _)| *u).sum() } else { 0 };
            if held != Decimal::new(want as i64, SCALE) {
                return Err(format!("recipient r{o} holds {held} of {a:?}, expected {}", amount(want)));
            }
        }
        let sender_held = e.adapter.balance_by_address_and_asset(&sender_addr, *a).await;
        let sender_want: u64 = if accepted { outs.iter().filter(|(x, _, w)| *x == i && *w == 3).map(|(_, u, _)| *u).sum() } else { in_sum(i) };
        if sender_held != Decimal::new(sender_want as i64, SCALE) {
            return Err(format!("sender holds {sender_held} of {a:?}, expected {}", amount(sender_want)));
        }
    }
    for o in &inputs {
        if e.adapter.get_utxo(o).await.is_some() == accepted {
            return Err(format!("input {}:{} spent={} after accepted={accepted}", &o.txid[..8], o.index, !accepted));
        }
    }

    Ok(accepted)
}

#[test]
fn plain_path_conserves_value_per_asset() {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let engine = RefCell::new(rt.block_on(ConsensusEngine::new("conservation-props")).unwrap());
    let verdicts = RefCell::new(Verdicts::new());
    let cases = pms_testkit::run_props("plain-path conservation", pms_testkit::props_config(), &case_strategy(), |c, n| {
        let accepted = rt.block_on(run_case(&mut engine.borrow_mut(), &c, n))?;
        let mut v = verdicts.borrow_mut();
        let k = v.entry(c.perturb.kind()).or_default();
        if accepted { k.0 += 1 } else { k.1 += 1 }
        Ok(())
    });
    let v = verdicts.borrow();
    let (accepted, refused) = v.values().fold((0, 0), |(a, r), (x, y)| (a + x, r + y));
    let get = |k: &str| v.get(k).copied().unwrap_or_default();
    println!(
        "\n{cases} cases: accepted {accepted} · refused {refused} · inflated outputs still covered by the burn: {}",
        get("inflate").0
    );
    for (k, (a, r)) in v.iter() {
        println!("  {k:<15} accepted {a:>3} · refused {r:>3}");
    }
    assert!(accepted >= cases / 4 && refused >= cases / 8, "both verdicts must be exercised");
    for k in ["none", "inflate", "deflate", "drop", "relabel", "duplicate-input"] {
        let (a, r) = get(k);
        assert!(a + r > 0, "perturbation {k} never exercised");
    }
    let (dup_accepted, dup_refused) = get("duplicate-input");
    assert!(dup_refused > 0 && dup_accepted == 0, "a duplicated input is always refused");
}
