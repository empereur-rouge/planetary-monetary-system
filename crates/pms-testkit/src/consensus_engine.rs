//! Moteur de consensus de test : le VRAI `persist_block`, sans HTTP.
//!
//! [`ConsensusEngine`] assemble un RocksDB temporaire, un DAG genesis et le
//! vrai `CoreAdapter`, puis forge des blocs signés par un Coordinator de test et
//! les passe à `persist_block` — le point de passage de `/submit/block` et du
//! P2P. Aucun handler, aucun gate serveur : un test écrit avec ce moteur prouve
//! qu'une règle tient AU CONSENSUS, même quand la clé la plus privilégiée signe
//! un bloc brut.
//!
//! Partagé par les tests de consensus de `pms-core` (`closed_loop_emission_test`,
//! `transfer_limits_test`, …) ; les tests de bout en bout par HTTP utilisent la
//! sandbox de `pms-server/tests/sandbox`.
//!
//! # Examples
//!
//! ```no_run
//! # async fn demo() -> anyhow::Result<()> {
//! use pms_testkit::ConsensusEngine;
//! use pms_storage::PutResult;
//! use pms_wallet::SignerBackend;
//! let mut e = ConsensusEngine::new("demo").await?;
//! let alice = pms_wallet::Wallet::from_seed(&[1u8; 32], None).unwrap();
//! let utxos = e.mint_outputs(&alice.get_address("8e"), &["100"]).await?;
//! let bob = pms_wallet::Wallet::from_seed(&[2u8; 32], None).unwrap().get_address("8e");
//! let (r, _) = e.send(&alice, &utxos[0], "100", &bob, "10").await?;
//! assert!(matches!(r, PutResult::Inserted));
//! # Ok(()) }
//! ```

use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use pms_config::{ConfigUpdate, GovernanceTier, LaunchProfile, TransferLimits, load_config};
use pms_core::{ConcurrentDag, CoreAdapter};
use pms_interface::NetDagAdapter;
use pms_storage::{ConfigStorage, PutResult};
use pms_storage::rocks_store::store::{RocksMemoryConfig, RocksStore};
use pms_types::{
    Block, MintClaim, OutputId, PayloadEnvelope, PlainPayload, Transaction, TxInput, TxOutput,
};
use pms_utils::compute_block_id;
use pms_wallet::{SignerBackend, Wallet};
use pms_wire::{WireBlock, WireMeta};
use rust_decimal::Decimal;

use crate::{TestCoordinator, forge_signed_wire_block_for_test, sign_tx_inputs};

/// Seed du Coordinator de test. La MÊME pour tous les moteurs :
/// `PMS_TEST_ADMIN_PUBKEY` est une variable de processus partagée par les tests
/// parallèles d'un binaire, elle doit désigner une seule clé.
pub const CONSENSUS_COORD_SEED: [u8; 32] = [42u8; 32];

/// Store éphémère + DAG genesis + `CoreAdapter` réel, et un Coordinator de
/// test déclaré admin de mint (override dev documenté de `validate_mint_policy`,
/// via `PMS_TEST_ADMIN_PUBKEY`).
pub struct ConsensusEngine {
    /// L'adapter réel (`CoreAdapter`) : `persist_block`, soldes, supply.
    pub adapter: Arc<dyn NetDagAdapter>,
    /// Le RocksDB du moteur, pour relire l'état persistant.
    pub store: Arc<RocksStore>,
    /// `network_id` + `protocol_version` de la config chargée.
    pub meta: WireMeta,
    /// Le Coordinator qui signe chaque bloc forgé.
    pub coord: TestCoordinator,
    /// Dernier bloc accepté : parent du prochain bloc forgé.
    pub tip: String,
    /// Nonce du dernier bloc forgé (rend chaque bloc unique).
    pub nonce: u64,
    /// Politique de validation déclarée (Coordinator), reprise par
    /// [`Self::restart`]. `None` = politique dev du moteur.
    policy: Option<pms_core::ValidatePolicy>,
}

impl ConsensusEngine {
    /// Moteur en config dev : aucune clé Coordinator déclarée dans la policy.
    pub async fn new(tag: &str) -> anyhow::Result<Self> {
        Self::build(tag, false, false).await
    }

    /// Variante où la clé Coordinator est déclarée dans la policy, comme en
    /// testnet / mainnet (en dev, aucune clé n'est configurée).
    pub async fn with_declared_coordinator(tag: &str) -> anyhow::Result<Self> {
        Self::build(tag, true, false).await
    }

    /// Coordinator declared AND single-writer enforced: only the current
    /// Coordinator key (or a key in its rotation grace window) may sign blocks.
    pub async fn with_single_writer(tag: &str) -> anyhow::Result<Self> {
        Self::build(tag, true, true).await
    }

    async fn build(tag: &str, declare_coordinator: bool, single_writer: bool) -> anyhow::Result<Self> {
        let coord = TestCoordinator::with_seed(&CONSENSUS_COORD_SEED);
        // SAFETY: même valeur écrite par tous les moteurs du processus.
        unsafe { std::env::set_var("PMS_TEST_ADMIN_PUBKEY", coord.wallet.encoded_public_key()) };
        let dir = tempfile::tempdir()?;
        let db_path = dir.path().join(format!("rocks-{tag}"));
        let store = Arc::new(
            RocksStore::new(
                db_path.to_string_lossy().as_ref(),
                256,
                "pms:test",
                None,
                &RocksMemoryConfig::default(),
            )
            .await?,
        );
        // Le dossier doit survivre au moteur (écritures de fond en cours).
        std::mem::forget(dir);
        let settings = load_config()?;
        let meta = WireMeta::from(&settings);
        let genesis = Block::genesis(compute_block_id);
        let tip = genesis.id.clone();
        let dag = Arc::new(ConcurrentDag::new_with_genesis(genesis));
        let policy = declare_coordinator.then(|| {
            let mut policy = pms_core::ValidatePolicy::from_global_config();
            policy.coordinator_public_key = Some(coord.wallet.encoded_public_key());
            if single_writer {
                policy.enforce_single_writer = true;
            }
            policy
        });
        let adapter: Arc<dyn NetDagAdapter> = build_adapter(dag, &store, &policy);
        Ok(Self {
            adapter,
            store,
            meta,
            coord,
            tip,
            nonce: 0,
            policy,
        })
    }

    /// Redémarre le moteur sur son RocksDB par le vrai chemin de redémarrage
    /// (cf. `pms-ledger/src/instance.rs`) : attend que le dernier bloc accepté
    /// soit écrit, puis reconstruit le DAG depuis le store, un adapter neuf (qui
    /// recharge ses états de consensus) et le set UTXO depuis la CF `utxo`. La
    /// RAM de l'ancien adapter est perdue, comme à un arrêt.
    ///
    /// L'attente de l'écriture est heuristique (le dernier bloc lu dans
    /// RocksDB, puis 200 ms pour le lot en cours) : il n'existe pas d'API pour
    /// vider la file de persistance.
    pub async fn restart(&mut self) -> anyhow::Result<()> {
        use pms_storage::DagStorage;
        for _ in 0..200 {
            if self.store.get_block(&self.tip).await?.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        anyhow::ensure!(self.store.get_block(&self.tip).await?.is_some(), "tip never persisted");
        // Laisse le consommateur finir le lot en cours d'écriture.
        tokio::time::sleep(Duration::from_millis(200)).await;
        self.store.flush_wal().await?;
        let dag = Arc::new(ConcurrentDag::bootstrap_from_store::<RocksStore>(&self.store).await?);
        let adapter = build_adapter(dag, &self.store, &self.policy);
        for (txid, index, uv) in self.store.iter_all_utxos()? {
            adapter.utxos.add(OutputId { txid, index }, uv.into_tx_output()).await;
        }
        adapter.utxos.rebuild_indexes().await;
        self.adapter = adapter;
        Ok(())
    }

    /// Forge, au-dessus du dernier bloc accepté, un bloc signé Coordinator
    /// portant `payload` — sans le persister.
    pub fn wire(&mut self, payload: PayloadEnvelope) -> WireBlock {
        self.nonce += 1;
        forge_signed_wire_block_for_test(
            vec![self.tip.clone()],
            &self.meta,
            &self.coord.wallet,
            self.nonce,
            Some(payload),
        )
    }

    /// Forge et persiste un bloc clair. Le tip n'avance que si le bloc est
    /// inséré. Renvoie le verdict du consensus et l'id du bloc.
    pub async fn persist(&mut self, payload: PlainPayload) -> anyhow::Result<(PutResult, String)> {
        let signer = self.coord.wallet.clone();
        self.persist_signed_by(&signer, payload).await
    }

    /// Comme [`Self::persist`], signé par `signer` (une autre clé que le
    /// Coordinator : intrus, nouvelle clé d'une rotation de récupération).
    pub async fn persist_signed_by(
        &mut self,
        signer: &Wallet,
        payload: PlainPayload,
    ) -> anyhow::Result<(PutResult, String)> {
        self.nonce += 1;
        let wb = forge_signed_wire_block_for_test(
            vec![self.tip.clone()],
            &self.meta,
            signer,
            self.nonce,
            Some(PayloadEnvelope::Plain(payload)),
        );
        let r = self.adapter.persist_block(&wb).await?;
        if matches!(r, PutResult::Inserted) {
            self.tip = wb.id.clone();
        }
        Ok((r, wb.id))
    }

    /// Mint natif SANS voie (accepté en profil `open` seulement) de
    /// `amounts` vers `to`, un output chacun. Échoue si le bloc est refusé.
    pub async fn mint_outputs(&mut self, to: &str, amounts: &[&str]) -> anyhow::Result<Vec<OutputId>> {
        let (r, id) = self
            .persist(PlainPayload::Mint {
                outputs: amounts
                    .iter()
                    .map(|a| TxOutput::new(to.to_string(), a.to_string(), None))
                    .collect(),
                claim: None,
            })
            .await?;
        anyhow::ensure!(matches!(r, PutResult::Inserted), "mint: {r:?}");
        Ok((0..amounts.len() as u32)
            .map(|index| OutputId {
                txid: id.clone(),
                index,
            })
            .collect())
    }

    /// Mint natif d'un output `amount` vers `to`, avec la voie `claim`.
    /// Renvoie le verdict brut (le test asserte refus ou acceptation).
    pub async fn mint_claimed(
        &mut self,
        to: &str,
        amount: &str,
        claim: Option<MintClaim>,
    ) -> anyhow::Result<(PutResult, String)> {
        self.persist(PlainPayload::Mint {
            outputs: vec![TxOutput::new(to.to_string(), amount.to_string(), None)],
            claim,
        })
        .await
    }

    /// `ConfigUpdate` BRUT (sans proposition) — n'est admis que s'il resserre.
    pub async fn raw_config(&mut self, update: ConfigUpdate) -> anyhow::Result<PutResult> {
        Ok(self.persist(PlainPayload::ConfigUpdate(update)).await?.0)
    }

    /// Fait entrer le ledger en `closed_loop` par un `ConfigUpdate` brut
    /// (resserrage instantané).
    pub async fn enter_closed_loop(&mut self) -> anyhow::Result<()> {
        let r = self
            .raw_config(ConfigUpdate::SetLaunchProfile {
                profile: LaunchProfile::ClosedLoop,
                genesis_supply: None,
            })
            .await?;
        anyhow::ensure!(matches!(r, PutResult::Inserted), "enter closed_loop: {r:?}");
        Ok(())
    }

    /// Fait passer `update` par la voie de gouvernance : proposition annoncée
    /// il y a `announced_days_ago` jours, avec l'`enact_after` qu'exige le
    /// consensus (`announced + required_timelock_ms` sur la config courante),
    /// puis enact. Échoue si l'un des deux blocs est refusé — notamment si le
    /// préavis n'est pas écoulé.
    pub async fn govern(
        &mut self,
        proposal_id: &str,
        update: ConfigUpdate,
        tier: GovernanceTier,
        announced_days_ago: u64,
    ) -> anyhow::Result<()> {
        let announced = pms_utils::ts_ms() - announced_days_ago * pms_config::DAY_MS;
        let current = self.store.get_runtime_config()?;
        let enact_after = announced + pms_config::required_timelock_ms(&update, &current, tier);
        let (r, _) = self
            .persist(PlainPayload::GovernanceProposal {
                proposal_id: proposal_id.to_string(),
                update,
                tier,
                reason: "consensus test".to_string(),
                announced_at_ms: announced,
                enact_after_ms: enact_after,
                authorization: None,
            })
            .await?;
        anyhow::ensure!(matches!(r, PutResult::Inserted), "{proposal_id} proposal: {r:?}");
        let (r, _) = self
            .persist(PlainPayload::GovernanceEnact {
                proposal_id: proposal_id.to_string(),
                reason: "consensus test".to_string(),
            })
            .await?;
        anyhow::ensure!(matches!(r, PutResult::Inserted), "{proposal_id} enact: {r:?}");
        Ok(())
    }

    /// `ConfigUpdate::SetTransferLimits` brut.
    pub async fn set_limits(&mut self, limits: TransferLimits) -> anyhow::Result<PutResult> {
        self.raw_config(ConfigUpdate::SetTransferLimits { limits }).await
    }

    /// Bloc `ChainDay { day }` (jour du DAG).
    pub async fn chain_day(&mut self, day: u64) -> anyhow::Result<PutResult> {
        Ok(self.persist(PlainPayload::ChainDay { day }).await?.0)
    }

    /// [`signed_transfer`] sur le réseau de ce moteur.
    pub fn transfer(
        &self,
        from: &Wallet,
        input: &OutputId,
        input_amount: &str,
        to: &str,
        amount: &str,
    ) -> Transaction {
        signed_transfer(from, input, input_amount, to, amount, &self.meta.network_id)
    }

    /// [`Self::transfer`] persisté en `TxUtxo` clair.
    pub async fn send(
        &mut self,
        from: &Wallet,
        input: &OutputId,
        input_amount: &str,
        to: &str,
        amount: &str,
    ) -> anyhow::Result<(PutResult, String)> {
        let tx = self.transfer(from, input, input_amount, to, amount);
        self.persist(PlainPayload::TxUtxo(tx)).await
    }

    /// Solde natif de `addr`.
    pub async fn balance(&self, addr: &str) -> Decimal {
        self.adapter.balance_by_address(addr).await
    }

    /// Supply native en circulation.
    pub async fn supply(&self) -> Decimal {
        self.adapter.circulating_supply().await.0
    }

    /// Attend (≤ 5 s) que l'écriture de fond ait rendu `check` vrai dans
    /// RocksDB ; panique sinon, en nommant `label`.
    pub async fn wait_store(&self, label: &str, check: impl Fn(&RocksStore) -> bool) {
        for _ in 0..100 {
            if check(&self.store) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("RocksDB never reflected: {label}");
    }
}

/// Adapter réel sur `store`, avec la politique déclarée s'il y en a une.
fn build_adapter(
    dag: Arc<ConcurrentDag>,
    store: &Arc<RocksStore>,
    policy: &Option<pms_core::ValidatePolicy>,
) -> Arc<CoreAdapter<RocksStore>> {
    match policy {
        Some(p) => CoreAdapter::new_with_policy(dag, store.clone(), p.clone(), 0, None),
        None => CoreAdapter::new(dag, store.clone(), 0, None),
    }
}

/// Transaction signée : `from` dépense `input` (valeur `input_amount`),
/// `amount` à `to`, 1 de frais brûlé, le reste rendu à `from`.
pub fn signed_transfer(
    from: &Wallet,
    input: &OutputId,
    input_amount: &str,
    to: &str,
    amount: &str,
    network_id: &str,
) -> Transaction {
    let dec = |s: &str| Decimal::from_str(s).expect("decimal amount");
    let change = dec(input_amount) - dec(amount) - Decimal::ONE;
    let mut outputs = vec![TxOutput::new(to.to_string(), amount.to_string(), None)];
    if change > Decimal::ZERO {
        outputs.push(TxOutput::new(from.get_address("8e"), change.to_string(), None));
    }
    let tx = Transaction {
        inputs: vec![TxInput { out: input.clone() }],
        outputs,
        fee: "1".to_string(),
        unlocks: vec![],
    };
    sign_tx_inputs(from, &tx, network_id)
}

/// Le verdict est-il un rejet dont la raison contient `needle` ?
pub fn rejected_for(r: &PutResult, needle: &str) -> bool {
    matches!(r, PutResult::Rejected(reason) if reason.contains(needle))
}
