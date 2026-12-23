//! Block persistence pipeline for the DAG.
//!
//! Contains `do_persist_block()` -- the full validation -> persistence -> UTXO
//! pipeline extracted from the `NetDagAdapter` impl so the trait impl in
//! `mod.rs` can remain thin.

use super::DOUBLE_SPEND_REJECTION;
use super::helpers::plain_payload_type_str;
use crate::CoreAdapter;
use crate::crypto::crypto::verify_block_signature;
use crate::validations::mint::validate_mint_security;
use crate::validations::nft::validate_nft_action;
use crate::validations::policy::validate_mint_policy;
use anyhow::Result;
use num_traits::ToPrimitive;
use pms_event::PmsEvent;
use pms_storage::coordinator_key_store::KeyRotationRecord;
use pms_storage::store::PutResult;
use pms_storage::{StoredBlock, UtxoDelta};
use pms_types::{Block, PayloadEnvelope, PlainPayload};
use pms_wire::WireBlock;

/// Somme des montants **natifs** (`asset_id == None`) d'un lot d'outputs.
///
/// Le frais de protocole est brûlé en PMS natif : un côté du bilan `in − out`
/// se lit toujours ainsi. Un montant illisible compte pour zéro — il ne peut
/// pas créer de PMS, et la conservation stricte par asset l'a déjà rejeté en
/// amont si elle était en cause.
fn native_total(outputs: &[pms_types::TxOutput]) -> rust_decimal::Decimal {
    outputs
        .iter()
        .filter(|o| o.asset_id.is_none())
        .filter_map(|o| rust_decimal::Decimal::from_str_exact(&o.amount).ok())
        .sum()
}

/// Single source for the BridgeMint replay reject reason, used by both the early
/// (durable + RAM) check and the authoritative atomic claim so the reject reason
/// can never drift by path (audit rang 3, B3).
fn bridge_replay_rejected(lock_block_id: &str) -> PutResult {
    PutResult::Rejected(format!(
        "bridge lock already consumed (replay): {lock_block_id}"
    ))
}

/// Reconcile a `BridgeMint`'s outputs against the source `BridgeLock` it claims
/// to back: the lock must be destined for `dest_ledger` (THIS ledger), and every
/// output must go to the lock's `dest_address` in the lock's `asset_id`, with the
/// outputs summing to EXACTLY the locked `amount`. Prevents minting more than was
/// locked (inflation), to the wrong recipient (theft), or onto a ledger other
/// than the lock's destination (cross-ledger double-mint — the `bridge_consumed`
/// anti-replay marker is per-destination-ledger, so without this check a single
/// lock could be minted once per ledger). (audit rang 3, B3)
fn reconcile_bridge_mint(
    outputs: &[pms_types::TxOutput],
    lock: &pms_interface::BridgeLockInfo,
    dest_ledger: &str,
) -> std::result::Result<(), String> {
    use rust_decimal::Decimal;
    use std::str::FromStr;
    if lock.dest_ledger_id != dest_ledger {
        return Err(format!(
            "bridge mint applied on ledger {dest_ledger} but lock is destined for {}",
            lock.dest_ledger_id
        ));
    }
    if outputs.is_empty() {
        return Err("bridge mint has no outputs".to_string());
    }
    let lock_amount = Decimal::from_str(&lock.amount)
        .map_err(|e| format!("bridge lock amount '{}' unparseable: {e}", lock.amount))?;
    let mut sum = Decimal::ZERO;
    for o in outputs {
        if o.asset_id != lock.asset_id {
            return Err(format!(
                "bridge mint asset {:?} != locked asset {:?}",
                o.asset_id, lock.asset_id
            ));
        }
        if o.address != lock.dest_address {
            return Err(format!(
                "bridge mint output address {} != locked dest_address {}",
                o.address, lock.dest_address
            ));
        }
        let amt = Decimal::from_str(&o.amount)
            .map_err(|e| format!("bridge mint output amount '{}' unparseable: {e}", o.amount))?;
        if amt < Decimal::ZERO {
            return Err("bridge mint output amount is negative".to_string());
        }
        sum += amt;
    }
    if sum != lock_amount {
        return Err(format!(
            "bridge mint total {sum} != locked amount {lock_amount} (inflation guard)"
        ));
    }
    Ok(())
}

impl<S> CoreAdapter<S>
where
    S: pms_storage::EngineStorage,
{
    /// 1.w') Autorité froide (0.37.0 B4e) d'un payload privilégié (ou d'un
    /// `ConfigUpdate` brut) : règles de `validations::cold_authority`, puis
    /// `request_id` pas encore consommé (verrou RAM des blocs en vol, registre
    /// permanent). `Ok(Some(id))` : à consommer au commit-point. Config
    /// illisible = refus (fail-closed).
    fn check_cold_authority<E: std::fmt::Display>(
        &self,
        p: &PlainPayload,
        runtime_cfg: &Result<pms_config::RuntimeConfig, E>,
        network_id: &str,
        recovery_rotation: bool,
    ) -> Result<Option<String>, String> {
        use crate::validations::cold_authority::{self as cold, COLD_AUTHORITY};
        let cfg = runtime_cfg
            .as_ref()
            .map_err(|e| format!("{COLD_AUTHORITY}: runtime config unreadable: {e}"))?;
        let request = cold::verify(p, cfg, network_id, self.ledger_label())?;
        let Some(id) = request else {
            if recovery_rotation {
                return Err(format!(
                    "{COLD_AUTHORITY}: a rotation signed by its new key needs the authority set's approval"
                ));
            }
            return Ok(None);
        };
        if self.authority_requests.lock().contains(&id) {
            return Err(cold::already_used(&id, None));
        }
        match self.store.consumed_authority_request(&id) {
            Ok(None) => Ok(Some(id)),
            Ok(Some(block)) => Err(cold::already_used(&id, Some(&block))),
            Err(e) => Err(format!("{COLD_AUTHORITY}: approval registry unreadable: {e}")),
        }
    }

    /// Résout les métadonnées « asset custom » d'un `asset_id` : un token
    /// (`token_registry`) OU une classe SFT (`sft_classes`, vue `TokenMetadata`
    /// via [`pms_types::SftClass::to_token_metadata`]). Les deux registres sont
    /// mutuellement exclusifs (namespace `:`), donc au plus un match. Fail-open à
    /// `None` sur erreur store. Point unique de résolution pour la validation de
    /// mint contraint ET la résolution du taux de demurrage.
    fn resolve_asset_metadata(&self, asset_id: &str) -> Option<pms_types::TokenMetadata> {
        // Fail-open view of the strict resolver: a store read error is swallowed
        // to `None`. Used by the two paths where a transient miss is tolerable and
        // fails safe: the demurrage-rate lookup (a missed rate just skips decay)
        // and constrained-mint validation (a missed cap/collateral falls back to
        // the Coordinator gate — see `validate_custom_asset_mints`). The royalty
        // settlement gate, which MUST be deterministic across nodes, uses the
        // fail-CLOSED `resolve_asset_metadata_strict` instead.
        self.resolve_asset_metadata_strict(asset_id).unwrap_or(None)
    }

    /// **Fail-CLOSED** resolution for the settlement path (audit F5).
    ///
    /// Unlike [`Self::resolve_asset_metadata`] (which swallows a store read error
    /// to `None`), this distinguishes `Ok(None)` — genuinely no registry entry,
    /// royalty legitimately absent — from `Err` — a transient RocksDB failure.
    /// The MarketSettle royalty gate MUST NOT treat a read error as "no royalty":
    /// that would both silently drop the creator's cut AND fork consensus (nodes
    /// with divergent store health would resolve different royalties and
    /// accept/reject the same block differently). On `Err` the settlement is
    /// rejected so every node reaches the same verdict.
    pub(super) fn resolve_asset_metadata_strict(
        &self,
        asset_id: &str,
    ) -> Result<Option<pms_types::TokenMetadata>, String> {
        match self.store.get_token(asset_id) {
            Ok(Some(m)) => return Ok(Some(m)),
            Ok(None) => {}
            Err(e) => return Err(format!("token registry read failed: {e}")),
        }
        match self.store.get_sft_class(asset_id) {
            Ok(Some(c)) => Ok(Some(c.to_token_metadata())),
            Ok(None) => Ok(None),
            Err(e) => Err(format!("sft registry read failed: {e}")),
        }
    }

    /// **Validation complète du plaintext d'un `TxUtxo`** — SOURCE UNIQUE de
    /// vérité partagée par le hot-path (payload `Plain`) ET les handlers qui
    /// chiffrent le payload (`wallet_send_tx`, `wallet_send_simple`).
    ///
    /// Exécute :
    ///   - [`validate_transaction_full`] : appariement input/unlock, signatures
    ///     ECDSA, binding ownership (C-1), autorisation des conditions de dépense
    ///     (MultiSig quorum / HashLock préimage), time-locks des inputs, **dédup
    ///     des inputs dupliqués** (anti-inflation), conservation par-asset
    ///     (demurrage-aware) ;
    ///   - **gel compliance** sur chaque adresse propriétaire d'input ET chaque
    ///     adresse de sortie.
    ///
    /// Retourne les outputs des inputs résolus (utile aux appelants pour dériver
    /// l'émetteur / le change).
    ///
    /// # Sécurité
    /// Un payload `TxUtxo` **chiffré** est opaque pour `persist_block` : le
    /// hot-path saute `validate_transaction_full`. Les handlers qui chiffrent un
    /// `TxUtxo` DOIVENT donc appeler cette fonction sur le plaintext AVANT
    /// chiffrement, sinon TOUS ces contrôles sont contournés (audit 2026-06,
    /// cause A : bypass compliance/time-lock/MultiSig + inflation par input
    /// dupliqué). Les deux chemins appelant cette MÊME fonction ne peuvent pas
    /// diverger.
    /// Détermine si une transaction doit être facturée à une **réserve de
    /// sponsorisation**, et pour combien (protocole 2.9 §6).
    ///
    /// Renvoie `Ok(None)` quand l'utilisateur a payé lui-même (ou qu'aucune
    /// sponsorisation ne s'applique), `Ok(Some((asset, frais)))` quand la
    /// réserve doit être débitée, et `Err(raison)` quand la transaction doit
    /// être refusée.
    ///
    /// # Ce que le consensus re-dérive lui-même
    ///
    /// Tout : l'asset concerné, l'assiette en unités de token, le frais attendu.
    /// Rien n'est lu d'un champ déclaré — un builder malveillant ne peut ni
    /// choisir sa facture ni désigner un pool qu'il ne devrait pas vider.
    ///
    /// # Deux règles volontairement simples
    ///
    /// - **Un seul actif custom par transaction sponsorisée.** Une transaction
    ///   qui en déplace plusieurs n'est pas sponsorisée : désigner « le » pool
    ///   payeur parmi plusieurs demanderait une règle d'arbitrage que personne
    ///   ne pourrait auditer de tête.
    /// - **Ou l'utilisateur paie tout, ou la réserve paie tout.** Pas de
    ///   partage : un frais réparti entre deux payeurs rend la comptabilité du
    ///   pool impossible à réconcilier avec les burns on-chain.
    ///
    /// Le multiplicateur de congestion n'est PAS appliqué ici — cohérent avec la
    /// validation des transferts natifs, qui est un plancher (cf.
    /// `apply_fee_multiplier`, phase 0). Conséquence assumée : une transaction
    /// sponsorisée ne paie pas la surcharge de congestion.
    async fn resolve_sponsored_charge(
        &self,
        tx: &pms_types::Transaction,
        policy: &crate::ValidatePolicy,
    ) -> Result<Option<pms_types_economics::SponsorCharge>, String> {
        use rust_decimal::Decimal;

        // 1) Un seul actif custom, sinon pas de sponsorisation.
        let mut assets = std::collections::BTreeSet::new();
        for out in &tx.outputs {
            if let Some(a) = out.asset_id.as_deref() {
                assets.insert(a);
            }
        }
        if assets.len() != 1 {
            return Ok(None);
        }
        let asset_id = assets
            .iter()
            .next()
            .copied()
            .unwrap_or_default()
            .to_string();

        let Some(pol) = self
            .store
            .resolve_asset_policy(&asset_id)
            .map_err(|e| format!("sponsored gas policy lookup: {e}"))?
        else {
            return Ok(None);
        };
        if pol.mode == pms_types::GasSponsorMode::Disabled {
            return Ok(None);
        }

        // 2) Assiette : les outputs de cet asset qui NE reviennent PAS au
        //    dépensier (le change n'est pas taxé), par identité d'adresse.
        let spender_id = match self.utxos.get(&tx.inputs[0].out).await {
            Some(o) => crate::validations::ownership::address_identity(&o.address),
            None => return Err("sponsored gas: spender input vanished".into()),
        };
        let taxable: Decimal = tx
            .outputs
            .iter()
            .filter(|o| o.asset_id.as_deref() == Some(asset_id.as_str()))
            .filter(|o| crate::validations::ownership::address_identity(&o.address) != spender_id)
            .filter_map(|o| Decimal::from_str_exact(&o.amount).ok())
            .sum();

        // 3) Frais attendu, avec les paramètres réseau courants.
        let rc = self.store.get_runtime_config().unwrap_or_default();
        let floor = Decimal::from_str_exact(&rc.base_fee).unwrap_or_default();
        let ratio = Decimal::from(rc.fee_rate_bps) / Decimal::from(10_000);
        // `user_can_pay = false` : le consensus ne connaît pas le solde PMS du
        // dépensier au moment du build. Le verdict qui compte ici est « ce que
        // l'utilisateur a RÉELLEMENT brûlé », mesuré juste après.
        let quote = pms_economics::sponsored_gas::quote_sponsored_gas(
            &pol,
            taxable,
            floor,
            ratio,
            Decimal::ONE,
            false,
        );

        // 4) Ce que l'utilisateur a effectivement brûlé.
        let mut native_in = Decimal::ZERO;
        for inp in &tx.inputs {
            if let Some(o) = self.utxos.get(&inp.out).await
                && o.asset_id.is_none()
            {
                native_in += Decimal::from_str_exact(&o.amount).unwrap_or_default();
            }
        }
        let burned = native_in - native_total(&tx.outputs);

        if burned >= quote.fee {
            // L'utilisateur a payé : la réserve n'est pas touchée.
            return Ok(None);
        }
        if quote.payer == pms_economics::sponsored_gas::GasPayer::User {
            // Un garde-fou de l'émetteur a écarté la sponsorisation (poussière,
            // frais au-dessus de sa borne) ET l'utilisateur n'a pas payé.
            return Err(format!(
                "insufficient fees and not eligible for sponsorship: {asset_id}"
            ));
        }

        // 5) Allowlist (2.9 P4b). Vérifiée ICI et pas au commit-point parce
        //    qu'elle est purement un état de store, donc déterministe et
        //    re-dérivable — contrairement au quota par adresse, qui vit en RAM.
        //    Fail-closed : une erreur de lecture REFUSE la sponsorisation. Sur
        //    un mode `allowlist_only`, l'émetteur a explicitement demandé que
        //    seuls les inscrits dépensent son argent ; en cas de doute on ne
        //    dépense pas.
        if pol.allowlist_only {
            match self.store.is_sponsor_allowed(&asset_id, &spender_id) {
                Ok(true) => {}
                Ok(false) => {
                    crate::metrics::SPONSOR_REFUSALS
                        .with_label_values(&[asset_id.as_str(), "not_allowlisted"])
                        .inc();
                    tracing::debug!(
                        "⛽ Sponsorisation refusée ({asset_id}) : dépensier hors allowlist"
                    );
                    return Err(format!(
                        "insufficient fees and not eligible for sponsorship: {asset_id}"
                    ));
                }
                Err(e) => {
                    tracing::warn!("sponsor allowlist lookup failed for {asset_id}: {e}");
                    return Err(format!(
                        "insufficient fees and not eligible for sponsorship: {asset_id}"
                    ));
                }
            }
        }

        // `policy` est le contexte de validation, inutilisé ici — le frais dépend
        // de la config runtime, pas de la ValidatePolicy.
        let _ = policy;
        Ok(Some(pms_types_economics::SponsorCharge {
            asset_id,
            fee: quote.fee,
            spender: spender_id,
        }))
    }

    /// Verrouille la réserve d'un asset, puis vérifie qu'elle peut couvrir
    /// `fee` — **source unique** des trois chemins qui débitent une réserve
    /// (payload chiffré, `TxUtxo`, `MarketSettle`).
    ///
    /// Le lock par asset est pris AVANT la lecture du solde et rendu à
    /// l'appelant, qui le tient jusqu'à l'apply : sans lui, deux blocs
    /// concurrents du même asset liraient le même `available` et le
    /// dépenseraient deux fois (le bug exact de l'ancien `consume_gas`).
    /// `.clone()` de l'`Arc` avant le `.await` — tenir un guard de shard
    /// DashMap à travers un point d'await est un deadlock.
    ///
    /// Le pré-contrôle porte sur la copie en mémoire (disponibilité +
    /// plafond journalier) ; le débit réel est appliqué au commit-point, sous
    /// le MÊME guard. Réserve épuisée ou plafond atteint ⇒ `Err`, donc bloc
    /// REFUSÉ, jamais accepté gratuitement — c'est tout l'objet de 2.9.
    ///
    /// Trois copies manuscrites signifiaient qu'un durcissement futur (métrique
    /// de refus, second garde-fou) atterrirait sur l'une et silencieusement pas
    /// sur les autres, et que le lock pouvait être oublié sur le chemin ajouté.
    async fn lock_and_precheck_sponsor_pool(
        &self,
        asset_id: &str,
        fee: rust_decimal::Decimal,
        now_ms: i64,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>, String> {
        let lock_arc = self
            .sponsor_pool_locks
            .entry(asset_id.to_string())
            .or_insert_with(|| std::sync::Arc::new(tokio::sync::Mutex::new(())))
            .clone();
        let guard = lock_arc.lock_owned().await;
        let cap = self
            .store
            .resolve_asset_policy(asset_id)
            .ok()
            .flatten()
            .and_then(|p| p.daily_cap_pms);
        match self.store.get_sponsor_pool(asset_id) {
            // `pool` est déjà une copie détachée du store : la muter ici ne
            // persiste rien, elle est jetée à la sortie de ce bloc.
            Ok(Some(mut pool)) => match pool.try_charge(fee, now_ms, cap) {
                Ok(()) => Ok(guard),
                Err(e) => {
                    tracing::info!("⛽ Sponsored gas refused for {asset_id}: {e:?}");
                    Err(format!("sponsor charge refused for {asset_id}: {e:?}"))
                }
            },
            Ok(None) => Err(format!("sponsored gas: no reserve for {asset_id}")),
            Err(e) => Err(format!("sponsored gas pool read: {e}")),
        }
    }

    /// Taux de démurrage (`bps/jour`, > 0) des actifs custom de `outputs` —
    /// la carte attendue par la conservation (`check_conservation`). Les
    /// actifs sans démurrage n'y figurent pas.
    pub(super) fn demurrage_rates(
        &self,
        outputs: &[pms_types::TxOutput],
    ) -> std::collections::HashMap<String, u32> {
        let assets: std::collections::HashSet<&str> =
            outputs.iter().filter_map(|o| o.asset_id.as_deref()).collect();
        assets
            .into_iter()
            .filter_map(|asset| {
                self.resolve_asset_metadata(asset)
                    .and_then(|m| m.demurrage_bps_per_day.filter(|bps| *bps > 0))
                    .map(|bps| (asset.to_string(), bps))
            })
            .collect()
    }

    /// The single `TxUtxo` validation, shared by the plain hot path
    /// (`persist_block`) and the encrypted handlers (`validate_txutxo_full`).
    /// The refusal carries its kind (API code) and the consensus reason.
    pub(crate) async fn validate_plain_txutxo(
        &self,
        tx: &pms_types::Transaction,
        policy: &crate::ValidatePolicy,
        now_ms: u64,
    ) -> Result<Vec<pms_types::TxOutput>, pms_interface::TxRejection> {
        use pms_interface::{TxRejectKind, TxRejection};
        use crate::validations::transactions::validate_transaction_full;

        // Plafonds d'inputs / outputs (0.38.0 B7d) — avant toute autre lecture,
        // signature ou UTXO.
        crate::validations::amount::check_tx_shape(tx, policy).map_err(utxo_rejection)?;

        // Résout les taux de demurrage des assets custom touchés (cf. hot-path).
        let demurrage_rates = self.demurrage_rates(&tx.outputs);

        let tx_input_outputs =
            validate_transaction_full(&self.utxos, tx, policy, now_ms, &demurrage_rates)
                .await
                .map_err(utxo_rejection)?;

        // Compliance : ni un input gelé, ni une clé gelée qui signe, ni une sortie
        // vers une partie gelée — adresse ou clé d'un ensemble MultiSig (0.40.0,
        // cf. `net_adapter::freeze`).
        if let Some(party) = self.frozen_party_among(&tx_input_outputs) {
            return Err(TxRejection::new(
                TxRejectKind::Frozen,
                format!("compliance: sender address is frozen: {party}"),
            ));
        }
        if let Some(pk) = self.frozen_signer_of(&tx.unlocks) {
            return Err(TxRejection::new(
                TxRejectKind::Frozen,
                format!("compliance: signing key is frozen: {pk}"),
            ));
        }
        if let Some(party) = self.frozen_party_among(&tx.outputs) {
            return Err(TxRejection::new(
                TxRejectKind::Frozen,
                format!("compliance: recipient address is frozen: {party}"),
            ));
        }

        // ── Mode restreint (protocole 2.10 P3) : boucle fermée ──────────────
        //
        // Un transfert ne peut aller que vers un ACCEPTEUR inscrit. C'est la
        // règle qui distingue une monnaie de boucle fermée (des « bits ») d'un
        // moyen de paiement librement transmissible : sans elle, le mode
        // restreint ne ferait que retirer la custody, et les avoirs resteraient
        // librement cessibles de pair à pair.
        //
        // **Pourquoi ICI et pas dans un handler** : `validate_plain_txutxo` est
        // la source unique de validation TxUtxo, partagée par le hot path de
        // persistance (donc `/submit/block` ET l'ingestion P2P) et par les
        // payloads chiffrés via `validate_txutxo_full`. Un contrôle posé dans un
        // handler HTTP serait contourné par un bloc soumis directement ou reçu
        // d'un pair — exactement le piège que `CLAUDE.md` documente.
        self.enforce_transfer_policy(tx, &tx_input_outputs, policy)?;

        Ok(tx_input_outputs)
    }

    /// Refuse toute sortie qui ne va ni vers un accepteur inscrit, ni vers
    /// l'émetteur lui-même (rendu de monnaie), ni vers une adresse de protocole.
    ///
    /// Extrait de [`Self::validate_plain_txutxo`] pour être testable seul et pour
    /// que la règle des trois exceptions soit énoncée à UN endroit.
    ///
    /// # Les trois sorties légitimes
    ///
    /// 1. **Accepteur inscrit** — le paiement lui-même.
    /// 2. **Retour à un émetteur** : toute identité qui possède déjà un input de
    ///    cette transaction. C'est le rendu de monnaie du modèle UTXO ; l'interdire
    ///    rendrait indépensable tout UTXO d'un montant supérieur au prix.
    /// 3. **Adresse de frais du protocole** : `policy.allowed_fee_addresses` —
    ///    la liste que le moteur utilise DÉJÀ pour valider le destinataire des
    ///    frais. La réutiliser évite une seconde définition de « qui est le
    ///    réseau » qui divergerait ; et les refuser bloquerait toute transaction
    ///    dès que `fee_rate_bps > 0`.
    ///
    /// # Fail-closed
    ///
    /// Une erreur de lecture du registre vaut « non inscrit » : en mode restreint,
    /// on refuse la transaction plutôt que d'ouvrir la boucle sur un incident de
    /// stockage.
    fn enforce_transfer_policy(
        &self,
        tx: &pms_types::Transaction,
        tx_input_outputs: &[pms_types::TxOutput],
        policy: &crate::ValidatePolicy,
    ) -> Result<(), pms_interface::TxRejection> {
        use pms_interface::{TxRejectKind, TxRejection};
        use std::collections::HashSet;

        // Le mode GLOBAL contraint toutes les sorties ; sinon seules celles dont
        // l'ACTIF est gravé le sont (2.10 P4).
        // Fail-closed (0.38.0 B7c): a config that cannot be read refuses the
        // transfer — it must not open the loop.
        let global = self
            .store
            .get_runtime_config()
            .map(|c| c.restricted_mode)
            .map_err(|e| {
                TxRejection::new(
                    TxRejectKind::Other,
                    format!("restricted mode: runtime config unreadable — transfer refused: {e}"),
                )
            })?;

        // Court-circuit du chemin chaud : hors mode global, une transaction qui ne
        // porte que du PMS natif (`asset_id = None`) ne peut être contrainte par
        // aucune politique d'actif — le natif n'a pas de `TokenMetadata`. On évite
        // ainsi toute lecture de registre sur le cas le plus fréquent.
        if !global && tx.outputs.iter().all(|o| o.asset_id.is_none()) {
            return Ok(());
        }

        let ident = |a: &str| crate::validations::ownership::address_identity(a);
        let senders: HashSet<String> = tx_input_outputs.iter().map(|o| ident(&o.address)).collect();
        // Adresses de frais, normalisées comme tout le reste : la config les
        // porte en bech32m alors qu'une sortie peut viser la forme pubkey-hex.
        let fee_addrs: HashSet<String> = policy
            .allowed_fee_addresses
            .iter()
            .map(|a| ident(a))
            .collect();

        for out in &tx.outputs {
            // Politique de l'actif porté par CETTE sortie. Fail-open à `Open` sur
            // erreur de lecture : c'est le mode global qui est le filet de
            // sécurité du réseau, et un actif non gravé n'a rien à contraindre.
            let asset_restricted = out
                .asset_id
                .as_deref()
                .and_then(|a| self.resolve_asset_metadata(a))
                .map(|m| m.transfer_policy.is_acceptors_only())
                .unwrap_or(false);
            if !global && !asset_restricted {
                continue;
            }

            let identity = ident(&out.address);
            if senders.contains(&identity) {
                continue; // rendu de monnaie
            }
            if fee_addrs.contains(&identity) {
                continue; // frais réseau
            }
            if self.store.is_acceptor(&identity).unwrap_or(false) {
                continue; // accepteur inscrit
            }
            // Le message distingue les deux origines : un intégrateur doit savoir
            // s'il attend 45 jours (mode réseau) ou si c'est définitif (actif gravé).
            let origin = if asset_restricted {
                "asset transfer policy (AcceptorsOnly, irreversible)"
            } else {
                "restricted mode"
            };
            return Err(TxRejection::new(
                TxRejectKind::NotAcceptor,
                format!("{origin}: recipient is not a registered acceptor: {}", out.address),
            ));
        }
        Ok(())
    }

    /// Full block persistence pipeline.
    ///
    /// Etapes:
    ///  0. Verification reseau + presence de la signature (niveau "auth" minimal).
    ///  1. Verifications legeres sur le `WireBlock` (taille payload, parents).
    ///  2. Persistance atomique en store (`StoredBlock`) -- source de verite.
    ///  3. Reconstruction du `Block` en RAM + mise a jour du DAG + finalite.
    ///  4. Persistance de la finalite (finals + dernier milestone) dans le store.
    /// Core persistence pipeline. `external_delta` is used for payloads the
    /// pipeline can't introspect (i.e. encrypted): the caller supplies the
    /// plaintext `UtxoDelta` so the spends are marked and the UTXO set is
    /// updated **inside the same critical section** as the block insert.
    /// Without this, the old `persist_block → apply_utxo_delta` sequence
    /// opened a race window where concurrent handlers could still see the
    /// inputs as spendable (audit finding H1).
    #[allow(clippy::too_many_lines)]
    pub(super) async fn do_persist_block_internal(
        &self,
        wb: &WireBlock,
        external_delta: Option<pms_storage::UtxoDelta>,
    ) -> Result<PutResult> {
        self.do_persist_block_internal_with(wb, external_delta, None)
            .await
    }

    /// Variante portant une **charge de gaz sponsorisée fournie par le handler**
    /// (protocole 2.9).
    ///
    /// Nécessaire pour les payloads CHIFFRÉS : le hot-path n'en voit que le
    /// ciphertext, donc il ne peut ni lire l'`asset_id` ni calculer l'assiette —
    /// il ne peut pas re-dériver la charge comme il le fait pour un `TxUtxo` en
    /// clair. Le handler est déjà l'autorité de validation sur ce chemin
    /// (`validate_txutxo_full`, audit « cause A ») ; il l'est donc aussi pour la
    /// facturation. Le débit reste appliqué au commit-point, sous le lock par
    /// asset, et écrit dans le `WriteBatch` du bloc.
    ///
    /// ⚠️ Limite assumée : sur ce chemin la charge n'est PAS vérifiée par le
    /// consensus. C'est la même limite que la validation elle-même, inhérente au
    /// chiffrement du payload — et le coordinateur est de toute façon le seul à
    /// pouvoir produire ces blocs (single-writer).
    pub(super) async fn do_persist_block_internal_with(
        &self,
        wb: &WireBlock,
        external_delta: Option<pms_storage::UtxoDelta>,
        external_sponsor_charge: Option<pms_types_economics::SponsorCharge>,
    ) -> Result<PutResult> {
        // ============================================================
        // 0) Use cached wire metadata (network_id + protocol_version).
        //    Avoids re-reading the config file on every block insertion.
        // ============================================================
        let meta = self.wire_meta.clone();
        let mut policy = self.policy.clone();

        // Charger la RuntimeConfig depuis le store (Hot-Swap)
        // et mettre a jour la policy avec les parametres dynamiques
        let runtime_cfg = self.store.get_runtime_config();
        if let Ok(runtime_config) = &runtime_cfg {
            policy.update_from_runtime_config(runtime_config);
            tracing::trace!(
                "RuntimeConfig applied: coordinator_fee={}bps, pow_bits={}",
                runtime_config.coordinator_fee_bps,
                runtime_config.min_pow_bits
            );
        }
        // Le delta vient-il du handler (payload chiffré) ? Capturé avant que
        // `external_delta` ne soit consommé.
        let delta_is_external = external_delta.is_some();

        // AUDIT v0.9.0: l'autorité par payload (authority.rs, mint, NFT) suit
        // la clé coordinator COURANTE — un `CoordinatorKeyRotate` transfère
        // immédiatement l'autorité à new_pk (les anciennes clés en grace
        // window peuvent encore signer des blocs ordinaires via le
        // single-writer gate, mais plus exercer d'autorité). Appliqué une
        // seule fois ici sur la policy déjà clonée, pas de re-clone par bloc.
        if let Some(current_pk) = self
            .key_rotation_state
            .read()
            .current_pk()
            .map(|s| s.to_string())
        {
            policy.coordinator_public_key = Some(current_pk);
        }

        let policy = &policy;

        // ============================================================
        // 1) VALIDATION WIRE-LEVEL (header + signer + signature + PoW)
        // ============================================================

        // 1.a) Verifier le network_id / protocol_version
        if wb.network_id != meta.network_id || wb.protocol_version != meta.protocol_version as u16 {
            return Ok(PutResult::Rejected(
                "wrong network_id or protocol_version".to_string(),
            ));
        }

        // 1.b) Cle publique obligatoire
        if wb.signer_pk_hex.trim().is_empty() {
            return Ok(PutResult::Rejected("missing signer public key".to_string()));
        }

        // 1.c) Signature obligatoire
        if wb.signature_hex.trim().is_empty() {
            return Ok(PutResult::Rejected("missing signature".to_string()));
        }

        // 1.d) Verification cryptographique reelle
        if let Err(e) = verify_block_signature(wb) {
            return Ok(PutResult::Rejected(format!("invalid signature: {e}")));
        }

        // ============================================================
        // 1.e) SINGLE WRITER ENFORCEMENT (Private DAG Mode)
        // ============================================================
        // En mode Single Writer, TOUS les blocs doivent etre signes par le
        // Coordinator. v0.7.4 generalises this from "the bootstrap pk" to
        // "any pk currently in the active set" so a `CoordinatorKeyRotate`
        // block can hand authority over without restarting the network.
        // The active set is `current_pk` ∪ {old_pk's still in their grace
        // window}. When no rotation has ever landed it equals
        // `{bootstrap_pk}` so behaviour is identical to pre-0.7.4.
        let now_ms_for_signers = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let accepted_signer_keys = self
            .key_rotation_state
            .read()
            .accepted_signer_keys(now_ms_for_signers);
        // AUDIT H-4 (v0.9.0): posture FAIL-CLOSED. Avant, un active set vide
        // (clé bootstrap absente, état de rotation corrompu) SAUTAIT le
        // contrôle — n'importe quel bloc auto-signé était accepté. Désormais,
        // en Testnet/Mainnet, active set vide ⇒ rejet de TOUS les blocs
        // jusqu'à correction de la config. Seul le mode Dev pur (aucune clé
        // coordinator configurée, par design) reste permissif.
        if policy.enforce_single_writer {
            let is_dev_mode = matches!(self.settings.network.mode, pms_config::NetworkMode::Dev);
            if let Err(reason) =
                single_writer_gate(&accepted_signer_keys, &wb.signer_pk_hex, is_dev_mode)
            {
                // Seule exception : la rotation de récupération (0.37.0 B4e §4.4),
                // signée par sa NOUVELLE clé. Elle ne passe ce portail que pour
                // être vérifiée plus bas : quorum de l'autorité froide, fenêtre
                // de grâce nulle, `old_pk` = clé courante.
                // Filtres bon marché d'abord : un bloc d'un signataire refusé
                // n'est décodé que s'il peut être une rotation de taille admise.
                let recovery = wb
                    .payload_json
                    .as_deref()
                    .filter(|s| s.len() <= policy.max_payload_bytes && s.contains("CoordinatorKeyRotate"))
                    .and_then(|s| serde_json::from_str::<PayloadEnvelope>(s).ok())
                    .is_some_and(|env| match env {
                        PayloadEnvelope::Plain(p) => crate::validations::cold_authority::is_recovery_rotation(
                            &p,
                            &wb.signer_pk_hex,
                        ),
                        _ => false,
                    });
                if !recovery {
                    tracing::warn!(
                        "🚫 Single Writer violation: block {} — {}",
                        &wb.id[..16.min(wb.id.len())],
                        reason
                    );
                    return Ok(PutResult::Rejected(format!("single_writer: {reason}")));
                }
            }
        }

        // [DEPRECATED] 1.f) PoW check removed for Private DAG
        // Server authority replaces Proof-of-Work. The coordinator's signature
        // is the sole validation mechanism. PoW logic kept for documentation purposes.
        // See: validate_wire_block_pow() in core_adapter.rs (disabled, always returns Ok)

        // ============================================================
        // 2) DECODAGE PAYLOAD + CONTROLES STRUCTURELS SIMPLES
        //    (taille JSON, parents uniques, self-parent, min parents apres bootstrap)
        // ============================================================

        // 2.b) Taille maximale du payload brut (anti-spam)
        if let Some(s) = &wb.payload_json {
            if s.len() > policy.max_payload_bytes {
                return Ok(PutResult::Rejected(format!(
                    "payload too large: {} > {}",
                    s.len(),
                    policy.max_payload_bytes
                )));
            }
        }

        // 2.c) Deserialisation en PayloadEnvelope (si non-null)
        let payload: Option<PayloadEnvelope> = match &wb.payload_json {
            None => None,
            Some(s) if s.trim().is_empty() || s == "null" => None,
            Some(s) => Some(serde_json::from_str::<PayloadEnvelope>(s)?),
        };

        // 1.v) INTÉGRITÉ DE L'ID DE BLOC (audit M-6, v0.9.0)
        //
        // L'id sert de clé d'idempotence/déduplication (AlreadyExists) et de
        // référence parent. Avant ce check, un producteur autorisé pouvait
        // forger un id arbitraire (collision volontaire pour masquer/évincer
        // un bloc, ou id ne correspondant pas au contenu). On recalcule l'id
        // depuis le contenu canonique — parents + nonce + en-tête d'enveloppe
        // (commitment SHA-256 du payload) — et on rejette tout mismatch.
        // Indépendant du formatting JSON du client : le payload est
        // re-sérialisé sous forme canonique serde avant hachage.
        {
            let expected_id = pms_utils::compute_block_id(&wb.parents, &payload, wb.nonce);
            if wb.id != expected_id {
                tracing::warn!(
                    "🚫 Block id mismatch: declared {} != computed {} (signer {})",
                    &wb.id[..16.min(wb.id.len())],
                    &expected_id[..16],
                    &wb.signer_pk_hex[..16.min(wb.signer_pk_hex.len())]
                );
                return Ok(PutResult::Rejected(
                    "block id does not match canonical content hash".to_string(),
                ));
            }
        }

        // 1.v') FORME DES MONTANTS ET DES ADRESSES (0.40.0) — structurel, avant
        // toute lecture d'état : chaque montant écrit est borné par `MAX_AMOUNT`
        // et chaque output créé va vers une adresse qu'une clé peut dépenser
        // (cf. `validations::output_form`).
        if let Some(PayloadEnvelope::Plain(p)) = &payload {
            if let Err(e) = crate::validations::output_form::check_payload_form(p) {
                let prefix = match e {
                    pms_errors::ValidationError::InvalidOutputAddress { .. }
                    | pms_errors::ValidationError::InvalidDestinationAddress => {
                        super::OUTPUT_ADDRESS_REJECTION
                    }
                    _ => super::AMOUNT_BOUND_REJECTION,
                };
                return Ok(PutResult::Rejected(format!("{prefix} {e}")));
            }
        }

        // 1.w) AUTORITÉ PAR TYPE DE PAYLOAD (audit C-2 extension, v0.9.0)
        //
        // Les checks coordinator-only (Milestone, ConfigUpdate, Reward,
        // TokenCreate, Bridge*, Freeze/Seize/Reverse, Contract*, etc.)
        // vivaient dans le validate_block legacy, retiré du hot path —
        // ils n'étaient donc plus appliqués qu'à travers l'enforcement
        // single-writer. On les ré-applique ICI, AVANT tout apply d'état.
        // La policy porte déjà la clé COURANTE (override rotation en tête
        // de fonction).
        // Une rotation de récupération (signée par `new_pk`) ne passerait pas
        // `require_coordinator` : ses règles propres sont vérifiées par
        // l'autorité froide ci-dessous et par l'arm de rotation.
        let recovery_rotation = matches!(
            &payload,
            Some(PayloadEnvelope::Plain(p))
                if crate::validations::cold_authority::is_recovery_rotation(p, &wb.signer_pk_hex)
        );
        if !recovery_rotation {
            if let Err(e) = crate::validations::authority::validate_payload_authority(
                Some(wb.signer_pk_hex.as_str()),
                payload.as_ref(),
                policy,
            ) {
                tracing::warn!(
                    "🚫 Payload authority violation on block {}: {e}",
                    &wb.id[..16.min(wb.id.len())]
                );
                return Ok(PutResult::Rejected(format!("payload authority: {e}")));
            }
        }

        // 1.w') AUTORITÉ FROIDE (0.37.0 B4e) — quorum M-of-N de l'ensemble
        // d'approbateurs gouverné du ledger pour les actes privilégiés, cf.
        // `validations::cold_authority`. Avant toute mutation d'état. Config
        // illisible = refus (fail-closed) pour tout payload concerné. Le
        // `request_id` est consommé au commit-point.
        let mut authority_request: Option<String> = None;
        if let Some(PayloadEnvelope::Plain(p)) = &payload {
            // La propriété d'un ledger custom est inscrite sur `main`, sous
            // l'autorité froide de `main` : un ledger ne peut pas transférer un
            // ledger (ni lui-même) sous son propre ensemble.
            if matches!(p, PlainPayload::LedgerOwnershipTransfer { .. }) && !self.is_main_ledger() {
                return Ok(PutResult::Rejected(
                    "ledger ownership transfer: recorded on the main ledger only".to_string(),
                ));
            }
            if p.approval_kind().is_some() || matches!(p, PlainPayload::ConfigUpdate(_)) {
                match self.check_cold_authority(p, &runtime_cfg, &meta.network_id, recovery_rotation) {
                    Ok(r) => authority_request = r,
                    Err(e) => {
                        tracing::warn!("🚫 Cold authority refused block {}: {e}", &wb.id[..16.min(wb.id.len())]);
                        return Ok(PutResult::Rejected(e));
                    }
                }
            }
        }

        // ============================================================
        // 1.pre) GATE STRUCTUREL + PARENTS — AVANT toute mutation d'état
        // ============================================================
        //
        // Audit A1 : les arms `1.*` ci-dessous (mint NFT, ConfigUpdate,
        // Governance, SFT, Royalty, Compliance, KeyRotation) MUTENT le registre
        // (`apply_mint`/`apply_action`/`apply_config_update`/`put_governance_*`/
        // `put_sft_class`/`put_token`/`freeze_address`/`record_key_rotation`…).
        // Ces écritures NE DOIVENT PAS s'appliquer si le bloc est ensuite rejeté
        // pour une raison structurelle (parents dupliqués, parent inexistant,
        // chaîne single-writer) ou parce qu'il est déjà présent : sinon on
        // obtient une mutation d'état SANS bloc DAG correspondant (viole
        // l'invariant « toute mutation = un bloc signé ») et une divergence entre
        // nœuds selon la santé de leur store. On hisse donc ICI, EN AMONT des arms
        // mutateurs, l'idempotence + les contrôles structurels de parents
        // (ex-2.d/2.e/2.f) + l'existence des parents (ex-4.a). Les payloads à UTXO
        // (TxUtxo/MarketSettle/Bridge/Seize/Reverse) restent en plus gardés au
        // commit-point atomique (`try_mark_spent`) en section 5.

        // (idempotence) Un bloc déjà présent ne ré-applique JAMAIS ses effets. Le
        // check autoritaire reste en section 5 (avant `apply_diff`) ; celui-ci
        // évite en amont de rejouer un arm mutateur sur un re-gossip / retry.
        if self.dag.contains_block(&wb.id) {
            return Ok(PutResult::AlreadyExists);
        }

        // (parents 2.d) Parents uniques + pas d'auto-parentage (protection de base)
        {
            use std::collections::HashSet;
            let mut seen = HashSet::new();
            if !wb.parents.iter().all(|p| seen.insert(p)) {
                return Ok(PutResult::Rejected("duplicate parent reference".into()));
            }
            if wb.parents.iter().any(|p| p == &wb.id) {
                return Ok(PutResult::Rejected("self-parent not allowed".into()));
            }
        }

        // (parents 2.e) Minimum de parents après bootstrap (soft anti-spam). En
        // mode single-writer, REMPLACÉ par enforce_single_parent (2.f ci-dessous).
        if !policy.enforce_single_writer {
            let dag_was_bootstrapped = { self.dag.len() > 1 };
            if dag_was_bootstrapped && wb.parents.len() < policy.min_parents_after_boot {
                let has_genesis = wb.parents.iter().any(|p| p == "genesis");
                let available_tips = self.dag.find_tips().len();
                if !(has_genesis && available_tips < policy.min_parents_after_boot) {
                    return Ok(PutResult::Rejected(format!(
                        "not enough parents after bootstrap: got {}, need {}. Tip: use 'genesis' as parent during bootstrap.",
                        wb.parents.len(),
                        policy.min_parents_after_boot
                    )));
                }
            }
        }

        // (parents 2.f) SINGLE WRITER : chaîne linéaire (exactement 1 parent, sauf
        // genesis à 0 parent).
        if self.settings.validation.enforce_single_writer {
            let is_genesis = payload
                .as_ref()
                .is_some_and(|p| matches!(p, PayloadEnvelope::Plain(PlainPayload::Genesis)));
            if !is_genesis && wb.parents.len() != 1 {
                tracing::warn!(
                    "🚫 Single Writer violation: block {} has {} parents (expected 1)",
                    &wb.id[..16.min(wb.id.len())],
                    wb.parents.len()
                );
                return Ok(PutResult::Rejected(format!(
                    "single_writer: block must have exactly 1 parent, got {}",
                    wb.parents.len()
                )));
            }
        }

        // (parents 4.a) Existence des parents (RAM DAG d'abord, puis store — gère
        // la race de persistance async). DOIT précéder les arms mutateurs.
        let t_parents_start = std::time::Instant::now();
        if policy.enforce_parent_existence {
            for parent_id in &wb.parents {
                let in_ram = self.dag.contains_block(parent_id);
                if !in_ram {
                    match self.store.get_block(parent_id).await {
                        Ok(Some(_)) => continue, // Parent in store
                        Ok(None) | Err(_) => {
                            return Ok(PutResult::Rejected(format!(
                                "dag validation failed: parent {} not found",
                                parent_id
                            )));
                        }
                    }
                }
            }
        }
        let t_parents = t_parents_start.elapsed();

        // 1.w') 0.35.0 A8 — sous `closed_loop`, saisie et inversion DÉPLACENT des
        // UTXOs existants, sans rien créer : inputs non dépensés, liés au
        // payload, conservation par actif (cf. `compliance_moves`). Sans cette
        // règle, un `Seize`/`Reverse` brut signé Coordinator était un mint hors
        // budget. Ici, après le gate structurel (un bloc déjà présent reste
        // `AlreadyExists`) et AVANT les arms qui écrivent : un refus ne laisse
        // pas d'entrée « seize »/« reverse » au journal de conformité.
        if let Err(reason) = self
            .validate_compliance_move(payload.as_ref(), now_ms_for_signers.max(0) as u64)
            .await
        {
            return Ok(PutResult::Rejected(reason));
        }

        // 1.w) PROFIL `closed_loop` (0.35.0 A3) — payloads qui créent du PMS natif
        // hors de tout budget : `Reward` / `EncryptedReward` (montant libre, aucun
        // producteur côté serveur) et le `Milestone` qui distribue le pool de
        // frais du store aux nœuds (en double du distributeur de frais). Refusés
        // sous `closed_loop` ; une config illisible vaut refus (fail-closed).
        if let Some(PayloadEnvelope::Plain(p)) = &payload {
            let unbudgeted = match p {
                PlainPayload::Reward { .. } => Some("Reward"),
                PlainPayload::EncryptedReward { .. } => Some("EncryptedReward"),
                PlainPayload::Milestone {
                    distribute_node_rewards: true,
                    ..
                } => Some("Milestone with node-reward distribution"),
                _ => None,
            };
            if let Some(kind) = unbudgeted {
                let closed = self
                    .store
                    .get_runtime_config()
                    .map(|c| c.launch_profile == pms_config::LaunchProfile::ClosedLoop)
                    .unwrap_or(true);
                if closed {
                    return Ok(PutResult::Rejected(format!(
                        "closed_loop: {kind} creates native PMS outside the emission budget"
                    )));
                }
            }
        }

        // Verrou des mints de PMS natif, tenu de la règle d'émission (1.x) jusqu'à
        // `apply_diff` (section 5) : la supply en circulation lue par la règle
        // inclut alors tout mint natif précédent. `None` pour tout autre bloc.
        let mut native_mint_guard: Option<tokio::sync::OwnedMutexGuard<()>> = None;

        // 1.x) Politique de mint (PlainPayload::Mint seulement)
        //
        // - Plain + Mint = visible -> on peut appliquer les regles de montant et d'admin.
        // - EncryptedPayload::Mint reste pour l'instant traite comme "opaque",
        //   la politique de mint ne peut pas etre appliquee dessus.
        if let Some(PayloadEnvelope::Plain(PlainPayload::Mint { outputs, claim })) = &payload {
            // Verification 1: Montant et politique generale (plafond par bloc =
            // `max_mint_per_block` gouverné ; config illisible ⇒ défaut).
            // L'allocation initiale (`Genesis`) n'a pas de plafond par bloc : son
            // montant exact est fixé par `[launch] genesis_supply` et vérifié par
            // la règle `closed_loop` (Verification 4), qui la refuse sinon.
            // Exemption SEULEMENT pour une genèse que la règle `closed_loop` va
            // juger : profil fermé et sorties toutes natives. Ailleurs, une voie
            // `Genesis` reste soumise au plafond par bloc.
            let mint_cfg = self.store.get_runtime_config().unwrap_or_default();
            let judged_genesis = *claim == Some(pms_types::MintClaim::Genesis)
                && mint_cfg.is_closed_loop()
                && outputs.iter().all(|o| o.asset_id.is_none());
            let max_mint_per_block = if judged_genesis {
                u64::MAX
            } else {
                mint_cfg.max_mint_per_block
            };
            if let Err(e) = validate_mint_policy(outputs, wb, &self.settings, max_mint_per_block) {
                return Ok(PutResult::Rejected(format!("mint policy violated: {e}")));
            }

            // Verification 1.b: Spend conditions (protocole 2.2) — un Mint
            // peut créer des outputs time-lockés / multisig / hashlock, mais
            // leurs conditions doivent être bien formées (adresse multisig
            // canonique, hash SHA-256 valide, M ≤ N, etc.).
            if let Err(e) = crate::validations::conditions::validate_output_conditions(outputs) {
                return Ok(PutResult::Rejected(format!("mint output condition: {e}")));
            }

            // Verification 2: SECURITE COORDINATEUR
            // Seul le Coordinateur peut minter (Mainnet/Testnet).
            //
            // v0.7.4: mint authority follows the **current** rotation
            // pointer, not the bootstrap key. So a `CoordinatorKeyRotate`
            // block atomically transfers the right to mint to `new_pk` —
            // old keys still in the SINGLE_WRITER grace window can sign
            // chain blocks but cannot mint. This is the conservative
            // choice for back-to-back rotations: mint is the most
            // sensitive authority, so we narrow it the moment the new
            // key is announced.
            //
            // v0.9.0: réutilise `policy` (clé bootstrap résolue par
            // ValidatePolicy::from_global_config + override rotation appliqué
            // en tête de fonction) — même sémantique, sans re-dérivation.
            if let Err(e) = validate_mint_security(wb, policy) {
                tracing::warn!(
                    "🚫 Unauthorized mint attempt blocked: {} from signer {}",
                    wb.id,
                    &wb.signer_pk_hex[..16.min(wb.signer_pk_hex.len())]
                );
                return Ok(PutResult::Rejected(format!(
                    "mint security: {}. Key: {:?}",
                    e, policy.coordinator_public_key
                )));
            }

            // Verification 3: MINT CONTRAINT PER-ASSET (plan 2.3 / 2.4, v0.10.0)
            //
            // Pour les outputs d'assets custom, le protocole enforce désormais
            // TokenMetadata : asset enregistré, signer == mint_authority,
            // granularité decimals, et supply cap (circulating + mint <=
            // max_supply, supply cache du ShardedUtxoSet). Le gate Coordinator
            // ci-dessus reste appliqué — ce check est per-asset, en plus.
            {
                use crate::validations::mint::{
                    minted_amounts_by_custom_asset, validate_custom_asset_mints,
                };
                let minted = match minted_amounts_by_custom_asset(outputs) {
                    Ok(m) => m,
                    Err(e) => {
                        return Ok(PutResult::Rejected(format!("mint amounts: {e}")));
                    }
                };
                if !minted.is_empty() {
                    let now_ms_mint = now_ms_for_signers.max(0) as u64;
                    let mut metadata = std::collections::HashMap::new();
                    let mut circulating = std::collections::HashMap::new();
                    let mut locked_collateral = std::collections::HashMap::new();
                    for asset_id in minted.keys() {
                        // NOTE fail-open assumé : une erreur RocksDB sur le
                        // lookup registry est traitée comme « non enregistré »
                        // (contraintes per-asset skippées, gate Coordinator
                        // conservé). À durcir avec la migration ApiError.
                        //
                        // Token OU classe SFT (mutuellement exclusifs, namespace `:`)
                        // → MÊME validation de mint contraint (mint_authority +
                        // max_supply). Résolution centralisée.
                        let meta = self.resolve_asset_metadata(asset_id);
                        // Le supply cache n'est interrogé que si une cap OU un
                        // collatéral existe — validate_custom_asset_mints
                        // traite une entrée absente comme ZERO.
                        if meta.as_ref().is_some_and(|m| {
                            m.max_supply.is_some() || m.collateral_address.is_some()
                        }) {
                            let (supply, _count) =
                                self.utxos.circulating_supply_by_asset(Some(asset_id)).await;
                            circulating.insert(asset_id.clone(), supply);
                        }
                        // Mint collatéralisé (2.3 v2) : somme des UTXOs de
                        // réserve ENCORE time-lockés à l'adresse déclarée
                        // (même ledger). Adresse de réserve dédiée → peu
                        // d'UTXOs, lookup par-mint (pas le hot path tx).
                        if let Some(m) = meta.as_ref() {
                            if let Some(reserve_addr) = &m.collateral_address {
                                let reserve_utxos = self.utxos.utxos_by_address(reserve_addr).await;
                                let locked = crate::validations::mint::sum_locked_collateral(
                                    &reserve_utxos,
                                    &m.collateral_asset_id,
                                    now_ms_mint,
                                );
                                locked_collateral.insert(asset_id.clone(), locked);
                            }
                        }
                        metadata.insert(asset_id.clone(), meta);
                    }
                    if let Err(e) = validate_custom_asset_mints(
                        outputs,
                        &wb.signer_pk_hex,
                        &minted,
                        &metadata,
                        &circulating,
                        &locked_collateral,
                    ) {
                        tracing::warn!(
                            "🚫 Custom-asset mint blocked on block {}: {e}",
                            &wb.id[..16.min(wb.id.len())]
                        );
                        return Ok(PutResult::Rejected(format!("token mint: {e}")));
                    }
                }
            }

            // Verification 4: ÉMISSION DE PMS NATIF AU CONSENSUS (0.35.0 A3) —
            // kill-switch `mint_enabled` sur les voies budgétées, et sous
            // `closed_loop` : voie obligatoire, budget de la période, plafond de
            // supply (cf. `native_emission`). En DERNIER dans l'arm : un mint
            // refusé plus haut ne consomme pas de budget.
            if outputs.iter().any(|o| o.asset_id.is_none()) {
                native_mint_guard = Some(self.native_mint_lock().lock_owned().await);
                // Une seconde livraison du MÊME bloc (re-gossip + soumission
                // directe) attendait ce verrou pendant que la première allait
                // jusqu'à l'insertion : elle ne doit pas re-consommer le budget.
                if self.dag.contains_block(&wb.id) {
                    return Ok(PutResult::AlreadyExists);
                }
                if let Err(reason) = self
                    .check_native_mint(outputs, *claim, now_ms_for_signers.max(0) as u64)
                    .await
                {
                    tracing::warn!(
                        "🚫 Native mint refused on block {}: {reason}",
                        &wb.id[..16.min(wb.id.len())]
                    );
                    return Ok(PutResult::Rejected(reason));
                }
            }
        }

        // 1.custodial) Mint custodial (protocole 2.8) — token OU classe SFT minté
        // par la SIGNATURE du `mint_authority` embarquée (PAS l'admin du DAG). Le
        // Coordinator forge/signe le bloc (single-writer) mais NE PEUT PAS minter la
        // classe/le token d'un créateur sans sa clé. Modèle : RoyaltyUpdate
        // (signature détachée vérifiée au persist) + anti-replay nonce (BridgeMint) +
        // cap sous lock per-asset (anti-TOCTOU d'inflation multi-opérateurs).
        //
        // Le gate coordinateur global du `Mint` (`validate_mint_security`) NE
        // s'applique PAS ici (payload distinct) — l'autorité dérive ENTIÈREMENT de
        // la signature du `mint_authority`. Aucun trou : le natif ne peut pas être
        // minté ici (tous les outputs doivent porter un asset_id enregistré), et
        // pour les assets custom la signature `mint_authority` est un gate PLUS fort
        // que le gate coordinateur pour le cas délégué.
        //
        // `asset_supply_guard` (lock d'émission per-asset, `asset_supply`) est
        // acquis par un `CustodialMint` (ici) ou un `GameSettle` (rendu par son
        // commit) et TENU jusqu'après `apply_diff` (section 5) : deux créations
        // concurrentes du MÊME asset ne peuvent pas lire la même
        // `circulating_supply` obsolète et dépasser le cap.
        let mut asset_supply_guard: Option<tokio::sync::OwnedMutexGuard<()>> = None;
        // Lock par asset du pool de sponsorisation (2.9), même forme que
        // `asset_supply_guard` : il sérialise la fenêtre lecture-du-solde →
        // apply, faute de quoi deux blocs concurrents du même asset liraient le
        // même solde et le dépenseraient deux fois (le bug exact de l'ancien
        // `consume_gas`). `None` pour tout autre payload → `drop` no-op.
        let mut sponsor_pool_guard: Option<tokio::sync::OwnedMutexGuard<()>> = None;
        // État post-mutation des pools touchés, écrit en absolu dans le
        // `WriteBatch` du bloc par le consommateur (cf. `BlockWrite`).
        let mut sponsor_pool_updates: Vec<pms_types_economics::SponsorPool> = Vec::new();
        // Mutations des limites de transfert de ce bloc (0.35.0 A6), écrites dans
        // son `WriteBatch` : instantané d'activation (arms de config), compteurs
        // et premiers crédits (commit-point), jour du DAG (`ChainDay`).
        let mut transfer_limit_writes = pms_storage::TransferLimitWrites::default();
        // Lot de gains de jeu admis (0.36.0 B1) : son verrou d'actif est tenu
        // jusqu'après `apply_diff` ; ses mutations vont dans le `WriteBatch`.
        let mut game_plan: Option<super::game_settlement::GameSettlePlan> = None;
        let mut game_settlement_writes: Option<pms_storage::GameSettlementWrites> = None;
        // Récompenses aux détenteurs (0.40.0 B3) : inscription admise (verrous
        // du calendrier tenus jusqu'au commit-point), puis mutations du bloc
        // (calendriers, index des blocages) pour son `WriteBatch`.
        let mut holder_reward_plan: Option<super::holder_rewards::HolderRewardPolicyPlan> = None;
        let mut holder_reward_payout_plan: Option<super::holder_reward_payout::HolderRewardPayoutPlan> = None;
        let mut holder_reward_writes = pms_storage::HolderRewardWrites::default();
        // `(asset_id, montant crédité)` d'un SponsorDeposit validé, appliqué au
        // commit-point (sous `sponsor_pool_guard`) et pas ici : un rejet
        // ultérieur (double-spend) ne doit laisser aucun crédit derrière lui.
        let mut sponsor_deposit: Option<(String, rust_decimal::Decimal)> = None;
        // Débit à imputer à une réserve pour une transaction sponsorisée
        // (asset, frais, dépensier). Appliqué au commit-point, comme le crédit
        // de dépôt — le dépensier y sert à décompter le quota par adresse.
        let mut sponsor_charge: Option<pms_types_economics::SponsorCharge> = None;
        // `(asset_id, montant brûlé)` d'un règlement validé, appliqué au commit-point.
        let mut sponsor_settle: Option<(String, rust_decimal::Decimal)> = None;
        // `(asset_id, montant retiré)` d'un retrait validé, appliqué au commit-point.
        let mut sponsor_withdraw: Option<(String, rust_decimal::Decimal)> = None;
        // Payload chiffré : la charge vient du handler. Le lock par asset est
        // pris ici, avant toute lecture de solde, et tenu jusqu'à l'apply.
        if let Some(charge) = external_sponsor_charge {
            match self
                .lock_and_precheck_sponsor_pool(
                    &charge.asset_id,
                    charge.fee,
                    now_ms_for_signers.max(0),
                )
                .await
            {
                Ok(guard) => {
                    sponsor_pool_guard = Some(guard);
                    sponsor_charge = Some(charge);
                }
                Err(reason) => return Ok(PutResult::Rejected(reason)),
            }
        }
        if let Some(PayloadEnvelope::Plain(PlainPayload::CustodialMint {
            asset_id,
            outputs,
            auth_pubkey_hex,
            auth_signature_b64,
            mint_nonce,
        })) = &payload
        {
            // (a) Structure : outputs non vides, TOUS sur `asset_id` (jamais natif
            //     ni un autre asset), conditions de dépense bien formées.
            if outputs.is_empty() {
                return Ok(PutResult::Rejected(
                    "custodial mint: no outputs".to_string(),
                ));
            }
            if outputs
                .iter()
                .any(|o| o.asset_id.as_deref() != Some(asset_id.as_str()))
            {
                return Ok(PutResult::Rejected(
                    "custodial mint: every output must carry the declared asset_id (native/other asset forbidden)".to_string(),
                ));
            }
            if let Err(e) = crate::validations::conditions::validate_output_conditions(outputs) {
                return Ok(PutResult::Rejected(format!(
                    "custodial mint output condition: {e}"
                )));
            }

            // (b) Résolution FAIL-CLOSED : l'asset DOIT être enregistré (token OU
            //     classe SFT). Un asset inconnu ou une erreur store → rejet (pas de
            //     fallback gate coordinateur, contrairement au Mint historique).
            let meta = match self.resolve_asset_metadata_strict(asset_id) {
                Ok(Some(m)) => m,
                Ok(None) => {
                    return Ok(PutResult::Rejected(format!(
                        "custodial mint: unknown asset {asset_id}"
                    )));
                }
                Err(e) => return Ok(PutResult::Rejected(format!("custodial mint: {e}"))),
            };

            // (c) Signature du `mint_authority` sur le message canonique (bind
            //     network_id + asset_id + outputs + nonce). Anti-forge.
            let msg = pms_types::custodial_mint_signing_message(
                &self.wire_meta.network_id,
                asset_id,
                outputs,
                mint_nonce,
            );
            if crate::validations::signature::verify_detached_signature(
                msg.as_bytes(),
                auth_pubkey_hex,
                auth_signature_b64,
            )
            .is_err()
            {
                return Ok(PutResult::Rejected(
                    "custodial mint: invalid mint_authority signature".to_string(),
                ));
            }

            // (d) Binding : la clé signataire DOIT dériver l'adresse `mint_authority`
            //     enregistrée (gère pubkey-hex ET bech32m).
            if !crate::validations::ownership::unlock_matches_address(
                auth_pubkey_hex,
                &meta.mint_authority,
            ) {
                return Ok(PutResult::Rejected(
                    "custodial mint: signer is not the asset mint_authority".to_string(),
                ));
            }

            // (e) Anti-replay EARLY reject (durable CF + RAM). Le claim autoritaire
            //     atomique est au commit-point (section 5, avant apply_diff).
            let consumed_key = pms_types::custodial_mint_consumed_key(asset_id, mint_nonce);
            let durably_consumed = match self.store.is_custodial_mint_consumed(&consumed_key).await
            {
                Ok(c) => c,
                Err(e) => {
                    return Ok(PutResult::Rejected(format!(
                        "custodial mint consumed lookup failed: {e}"
                    )));
                }
            };
            if durably_consumed || self.dag.is_custodial_mint_consumed_ram(&consumed_key) {
                return Ok(PutResult::Rejected(format!(
                    "custodial mint nonce already consumed (replay): {asset_id}"
                )));
            }

            // (f) Compliance : aucune adresse d'output gelée (plus strict que le Mint
            //     admin — l'autorité étant déléguée à un opérateur semi-fiable, un
            //     mint vers une adresse gelée serait un vecteur d'évasion). FAIL-CLOSED
            //     (audit F2) : une erreur store rejette (jamais « pas gelé » par
            //     défaut), pour ne pas bypasser la compliance ni forker le consensus
            //     selon la santé du store. Le rejet précède le claim du nonce (section
            //     5) → l'opérateur peut retenter sans brûler le nonce.
            //     Une partie est l'adresse ou une clé d'un ensemble MultiSig (0.40.0).
            if let Some(party) = self.frozen_party_among(outputs) {
                return Ok(PutResult::Rejected(format!(
                    "compliance: recipient address is frozen: {party}"
                )));
            }

            // Montants mintés par asset (checked_add anti-overflow). FONCTION PURE des
            // `outputs` → calculée HORS lock (n'accède à aucun état de supply partagé).
            let minted = match crate::validations::mint::minted_amounts_by_custom_asset(outputs) {
                Ok(m) => m,
                Err(e) => {
                    return Ok(PutResult::Rejected(format!("custodial mint amounts: {e}")));
                }
            };

            // (g) CAP sous LOCK per-asset (anti-TOCTOU d'inflation). Le guard est
            //     tenu de la lecture de la supply JUSQU'À `apply_diff`. On récupère
            //     l'Arc<Mutex> (RefMut DashMap droppée avant l'await → pas de deadlock
            //     de shard), puis on lock_owned. Seuls la lecture supply + la validation
            //     du cap sont sous le lock (le calcul `minted` ci-dessus, pur, ne l'est pas).
            //     NOTE (audit F3) : ce lock (`lock_asset_supply`) est partagé avec
            //     `GameSettle` (0.36.0 B1) — les deux voies qui créent un asset
            //     custom hors `Mint` classique. Il n'est PAS partagé avec le `Mint`
            //     classique ni `BridgeMint`, mais ce n'est pas exploitable pour un
            //     asset custodial : son `mint_authority` ≠ coordinateur, donc un
            //     `Mint` classique de cet asset est rejeté par
            //     `validate_custom_asset_mints`, et `BridgeMint` ne crée que des
            //     assets bridgés. (Le `Mint` classique porte le MÊME TOCTOU de cap
            //     pré-existant pour les assets coordinateur-mintés cappés — dont un
            //     actif de jeu ; le généraliser exigerait un lock multi-asset
            //     ordonné — évité ici, blast-radius consensus — à traiter
            //     séparément.)
            asset_supply_guard = Some(self.lock_asset_supply(asset_id).await);

            let now_ms_cm = now_ms_for_signers.max(0) as u64;
            if let Err(e) = self
                .check_asset_supply_cap(asset_id, meta, outputs, &minted, now_ms_cm)
                .await
            {
                tracing::warn!(
                    "🚫 Custodial mint blocked on block {}: {e}",
                    &wb.id[..16.min(wb.id.len())]
                );
                return Ok(PutResult::Rejected(format!("custodial mint: {e}")));
            }
        }

        // 1.x') Règlement de gains de jeu (0.36.0 B1) — cf. `game_settlement`.
        if let Some(PayloadEnvelope::Plain(PlainPayload::GameSettle {
            asset_id,
            batch_id,
            day,
            outputs,
            service_pubkey_hex,
            service_signature_b64,
        })) = &payload
        {
            let input = super::game_settlement::GameSettleInput {
                asset_id,
                batch_id,
                day: *day,
                outputs,
                service_pubkey_hex,
                service_signature_b64,
            };
            match self
                .admit_game_settle(input, runtime_cfg.as_ref().ok(), now_ms_for_signers.max(0) as u64)
                .await
            {
                Ok(plan) => game_plan = Some(plan),
                Err(reason) => return Ok(PutResult::Rejected(reason)),
            }
        }

        // 1.x'') Versement des récompenses aux détenteurs (0.40.0 B3d) — cf.
        // `holder_reward_payout`. Les dus sont réglés au commit-point.
        if let Some(PayloadEnvelope::Plain(PlainPayload::HolderRewardPayout { asset_id, start_day, lines })) =
            &payload
        {
            // PMS natif : même verrou qu'un `Mint` natif, tenu jusqu'à
            // l'insertion (une entrée en `closed_loop` ou un recyclage
            // concurrent voient ce versement entièrement avant ou après).
            if asset_id.is_none() {
                native_mint_guard = Some(self.native_mint_lock().lock_owned().await);
                if self.dag.contains_block(&wb.id) {
                    return Ok(PutResult::AlreadyExists);
                }
            }
            match self
                .admit_holder_reward_payout(asset_id, *start_day, lines, now_ms_for_signers.max(0) as u64)
                .await
            {
                Ok(plan) => holder_reward_payout_plan = Some(plan),
                Err(reason) => return Ok(PutResult::Rejected(reason)),
            }
        }

        // 1.y) Validation NFT (PlainPayload::Nft)
        //
        // - Valide l'action NFT (ownership, existence, autorisation)
        // - Applique au store si valide (Mint -> apply_mint, Transfer/Burn -> apply_action)
        if let Some(PayloadEnvelope::Plain(PlainPayload::Nft(action))) = &payload {
            let signer_pk = &wb.signer_pk_hex;

            if let Err(e) = validate_nft_action(
                action,
                signer_pk,
                policy.coordinator_public_key.as_deref(),
                self.store.as_ref(),
            ) {
                tracing::warn!(
                    "🚫 NFT action rejected: {} - token: {}",
                    e,
                    action.token_id()
                );
                return Ok(PutResult::Rejected(format!("NFT validation: {}", e)));
            }

            // ── Mode restreint (2.10) : le SECOND registre d'ownership ─────
            //
            // Les NFT ne passent PAS par `validate_plain_txutxo` : leur propriété
            // vit dans un registre distinct du moteur UTXO. La règle des
            // accepteurs doit donc être appliquée ici AUSSI, sans quoi la
            // cession pair-à-pair — précisément ce que le mode ferme — reste
            // ouverte pour les NFT.
            //
            // **Invariant à tenir** : la règle vit à DEUX endroits, un par
            // registre d'ownership (`enforce_transfer_policy` pour les UTXO,
            // ici pour les NFT). Ce n'est pas une source unique, et il ne faut
            // pas le croire — un troisième registre d'ownership exigerait un
            // troisième point d'application.
            //
            // Seul le mode GLOBAL s'applique : un NFT n'a pas de
            // `TokenMetadata`, donc aucune `TransferPolicy` par actif ne peut le
            // viser (même situation que le PMS natif).
            if let pms_types_nft::NftAction::Transfer { to, .. } = action {
                if self
                    .store
                    .get_runtime_config()
                    .map(|c| c.restricted_mode)
                    .unwrap_or(false)
                {
                    let identity = crate::validations::ownership::address_identity(to);
                    // Pas d'exception « rendu de monnaie » ici : un NFT est
                    // indivisible, un transfert vers soi-même est un no-op et non
                    // une contrainte du modèle UTXO.
                    if !self.store.is_acceptor(&identity).unwrap_or(false) {
                        return Ok(PutResult::Rejected(format!(
                            "restricted mode: NFT recipient is not a registered acceptor: {to}"
                        )));
                    }
                }
            }

            // Applique l'action (modifie ownership)
            // Privacy: Pour Mint, on utilise apply_mint avec block_id
            // Privacy: Pour Transfer avec re-encryption, on utilise apply_transfer
            use pms_types_nft::NftAction;
            let apply_result = match action {
                NftAction::Mint {
                    token_id, creator, ..
                } => {
                    // Privacy-first: stocke (token_id, owner, block_id) - pas de metadata
                    self.store.apply_mint(token_id, creator, &wb.id)
                }
                NftAction::Transfer {
                    token_id,
                    to,
                    new_owner_x25519_pubkey,
                    ..
                } => {
                    // Si new_owner_x25519_pubkey est fourni, on met a jour le block_id
                    // pour pointer vers ce bloc Transfer (qui contiendra les metadonnees
                    // re-chiffrees pour le nouveau owner via le serveur coordinator)
                    if new_owner_x25519_pubkey.is_some() {
                        // Re-encryption: le bloc Transfer devient la nouvelle reference
                        self.store.apply_transfer(token_id, to, &wb.id)
                    } else {
                        // Transfer simple sans re-encryption (ancien owner garde acces)
                        self.store.set_owner(token_id, to)
                    }
                }
                _ => {
                    // Burn, Use, BatchBurn
                    self.store.apply_action(action)
                }
            };

            if let Err(e) = apply_result {
                tracing::error!("❌ NFT apply failed: {}", e);
                return Ok(PutResult::Rejected(format!("NFT apply failed: {}", e)));
            }

            // Emet l'evenement NFT sur le bus
            self.event_bus
                .emit(PmsEvent::nft(wb.id.clone(), action.clone()));

            tracing::info!(
                "✅ NFT action applied: {} - token: {}",
                action.action_type_str(),
                action.token_id()
            );
        }

        // 1.z) ConfigUpdate BRUT — appliqué sans annonce, donc admis seulement
        // s'il RESSERRE. C'est `pms_config::notice_elapsed` avec une annonce à
        // l'instant : tout desserrage passe par proposition → timelock → enact.
        // Évalué sous le verrou d'écriture de config, sur la valeur exacte que la
        // mise à jour modifie ; une config illisible vaut refus.
        //
        // Limite assumée (comme l'arm `GovernanceProposal`) : la décision dépend
        // de la config du nœud qui valide. Le single-writer ordonne les blocs et
        // les suiveurs les rejouent dans l'ordre DAG.
        if let Some(PayloadEnvelope::Plain(PlainPayload::ConfigUpdate(update))) = &payload {
            let now = now_ms_for_signers.max(0) as u64;
            let tier = pms_config::min_tier(update);
            let was_closed = std::sync::atomic::AtomicBool::new(false);
            let cooldown_before = std::sync::atomic::AtomicU32::new(0);
            // Politique native des récompenses (0.40.0 B3b) : calendrier planifié
            // sous le verrou d'écriture de config, écrit après l'application.
            let native_hr = super::holder_rewards::NativeHolderRewardHook::prepare(self).await;
            let tighten_only = |current: &pms_config::RuntimeConfig| {
                was_closed.store(
                    current.launch_profile == pms_config::LaunchProfile::ClosedLoop,
                    std::sync::atomic::Ordering::Relaxed,
                );
                cooldown_before.store(
                    current.transfer_limits.cooldown_days(),
                    std::sync::atomic::Ordering::Relaxed,
                );
                pms_config::notice_elapsed(update, current, tier, now, now, now).map_err(|_| {
                    format!(
                        "raw ConfigUpdate must tighten; '{}' loosens and requires \
                         GovernanceProposal + timelock + GovernanceEnact",
                        update.description()
                    )
                })?;
                native_hr.plan(self, current, update, &wb.id)
            };
            // L'historique de config est horodaté avec la même horloge que le
            // reste de la validation de ce bloc (les blocs ne portent pas de ts).
            match self.store.apply_config_update_checked(
                update,
                &wb.id,
                now_ms_for_signers,
                &tighten_only,
            ) {
                Err(pms_storage::ConfigApplyError::Refused(reason)) => {
                    return Ok(PutResult::Rejected(reason));
                }
                Ok(new_config) => {
                    native_hr.commit(self, &wb.id, &mut holder_reward_writes);
                    self.note_launch_profile_change(
                        was_closed.load(std::sync::atomic::Ordering::Relaxed),
                        &new_config,
                    )
                        .await;
                    transfer_limit_writes.first_seen.extend(
                        self.note_transfer_limits_change(
                            cooldown_before.load(std::sync::atomic::Ordering::Relaxed),
                            &new_config,
                        )
                        .await,
                    );
                    tracing::info!(
                        "✅ Config update applied: {} - fee_rate={}bps, coordinator={}bps, treasury={}bps",
                        update.description(),
                        new_config.fee_rate_bps,
                        new_config.coordinator_fee_bps,
                        new_config.treasury_fee_bps
                    );
                }
                Err(e) => {
                    tracing::error!("❌ ConfigUpdate apply failed: {}", e);
                    return Ok(PutResult::Rejected(format!("ConfigUpdate failed: {}", e)));
                }
            }
        }

        // 1.gov) Gouvernance timelock (plan §4). Proposal → stocke le record
        // (Pending) ; Enact → vérifie timelock écoulé + statut Pending puis
        // applique le ConfigUpdate (apply_config_update_checked) ; Cancel →
        // marque Cancelled. Les checks statut + timelock rendent l'enact
        // idempotent ET inviolable (rejet avant expiration → aucun bloc forgé).
        if let Some(PayloadEnvelope::Plain(PlainPayload::GovernanceProposal {
            proposal_id,
            update,
            tier,
            reason,
            announced_at_ms,
            enact_after_ms,
            ..
        })) = &payload
        {
            // Le proposal_id est content-addressed (SHA-256 du changement) — mais
            // `put_governance_proposal` est un write aveugle. On garde l'unicité
            // ICI, au niveau DAG (source de vérité) : un id déjà connu ne doit
            // JAMAIS écraser silencieusement un record existant (overwrite d'une
            // proposition Pending/Enacted/Cancelled). Une vraie re-proposition
            // obtient un id distinct via un `announced_at_ms` frais.
            match self.store.get_governance_proposal(proposal_id) {
                Ok(Some(_)) => {
                    return Ok(PutResult::Rejected(format!(
                        "governance proposal already exists: {proposal_id}"
                    )));
                }
                Ok(None) => {}
                Err(e) => {
                    return Ok(PutResult::Rejected(format!(
                        "governance proposal lookup failed: {e}"
                    )));
                }
            }
            // PAS de check `announced_at ≈ horloge-du-validateur` ICI : la
            // validation persist est ré-exécutée lors du SYNC P2P (blocks.rs) et du
            // replay — comparer `announced_at` à l'horloge COURANTE rejetterait tout
            // bloc de gouvernance historique resynchronisé (l'horloge a avancé) →
            // sync non-déterministe. Dans le modèle single-writer, seul le
            // Coordinator (de confiance) peut forger une proposition, et son handler
            // `admin_propose` estampille `announced_at = now`. La garantie « pas de
            // back-dating » repose sur la TRANSPARENCE : le bloc proposal apparaît
            // dans le DAG en temps réel, observable par le public, qui compare
            // `announced_at` à l'arrivée réelle du bloc. La validation ci-dessous
            // (relation `enact_after == announced_at + durée`) est déterministe et
            // sûre au replay/sync.
            //
            // PALIER MINIMUM (G4) — le palier déclaré doit respecter le minimum du
            // paramètre (table §2). Empêche de faire passer un changement Policy/
            // Constitution en « Operator 7 j ».
            if let Err(reason) = pms_config::validate_tier(update, *tier) {
                return Ok(PutResult::Rejected(reason));
            }
            // ASYMÉTRIE tighten/loosen (G5) — la DIRECTION est calculée par le
            // protocole depuis la config COURANTE, pas déclarée par le proposant.
            // On re-dérive l'`enact_after` attendu (instantané si tighten, plein
            // sinon) et on rejette toute incohérence : un proposant ne peut donc
            // pas réclamer un timelock court pour un desserrage.
            let current_cfg = match self.store.get_runtime_config() {
                Ok(c) => c,
                Err(e) => {
                    return Ok(PutResult::Rejected(format!(
                        "governance proposal: runtime config unavailable: {e}"
                    )));
                }
            };
            // PROFIL DE LANCEMENT (0.35.0 A2) — sous `closed_loop`, une proposition
            // qui allumerait un interrupteur interdit est refusée dès l'annonce
            // (l'enact la refuserait de toute façon, via `apply_update`).
            if let Some(feature) = current_cfg.feature_forbidden_by(update) {
                return Ok(PutResult::Rejected(format!(
                    "governance proposal: feature '{}' is forbidden by the closed_loop launch profile",
                    feature.as_str()
                )));
            }
            let expected_timelock = pms_config::required_timelock_ms(update, &current_cfg, *tier);
            let expected_enact_after = announced_at_ms.saturating_add(expected_timelock);
            if *enact_after_ms != expected_enact_after {
                return Ok(PutResult::Rejected(format!(
                    "governance proposal: enact_after mismatch (declared={}, expected announced_at+{}ms={})",
                    enact_after_ms, expected_timelock, expected_enact_after
                )));
            }
            let record = pms_config::GovernanceProposalRecord {
                proposal_id: proposal_id.clone(),
                update: update.clone(),
                tier: *tier,
                reason: reason.clone(),
                announced_at_ms: *announced_at_ms,
                enact_after_ms: *enact_after_ms,
                status: pms_config::GovernanceStatus::Pending,
                proposal_block_id: wb.id.clone(),
                enact_block_id: None,
                cancel_block_id: None,
                // Un desserrage sous un ensemble installé a passé son quorum au
                // 1.w' (même config) : on retient lequel, l'enact l'exige.
                approved_under: crate::validations::cold_authority::approving_set(update, &current_cfg).cloned(),
            };
            if let Err(e) = self.store.put_governance_proposal(&record) {
                return Ok(PutResult::Rejected(format!(
                    "governance proposal store failed: {e}"
                )));
            }
            tracing::info!(
                "🏛️ Governance proposal {} ({}) announced — enact_after={} (block {})",
                proposal_id,
                tier.as_str(),
                enact_after_ms,
                wb.id
            );
        }
        if let Some(PayloadEnvelope::Plain(PlainPayload::GovernanceEnact { proposal_id, .. })) =
            &payload
        {
            let now_ms = now_ms_for_signers.max(0) as u64;
            let record = match self.store.get_governance_proposal(proposal_id) {
                Ok(Some(r)) => r,
                Ok(None) => {
                    return Ok(PutResult::Rejected(format!(
                        "governance enact: unknown proposal {proposal_id}"
                    )));
                }
                Err(e) => {
                    return Ok(PutResult::Rejected(format!(
                        "governance enact lookup failed: {e}"
                    )));
                }
            };
            if record.status != pms_config::GovernanceStatus::Pending {
                return Ok(PutResult::Rejected(format!(
                    "governance enact: proposal {proposal_id} not pending (status={})",
                    record.status.as_str()
                )));
            }
            // TIMELOCK (G2) + préavis re-dérivé : `pms_config::notice_elapsed`
            // exige `enact_after` ET le préavis que la config COURANTE impose depuis
            // l'annonce — une proposition instantanée devenue un desserrage parce
            // que la config a bougé doit être re-proposée. Évalué sous le verrou
            // d'écriture, sur la valeur exacte que l'enact modifie.
            let was_closed = std::sync::atomic::AtomicBool::new(false);
            let cooldown_before = std::sync::atomic::AtomicU32::new(0);
            let native_hr = super::holder_rewards::NativeHolderRewardHook::prepare(self).await;
            let notice_ok = |current: &pms_config::RuntimeConfig| {
                was_closed.store(
                    current.launch_profile == pms_config::LaunchProfile::ClosedLoop,
                    std::sync::atomic::Ordering::Relaxed,
                );
                cooldown_before.store(
                    current.transfer_limits.cooldown_days(),
                    std::sync::atomic::Ordering::Relaxed,
                );
                // AUTORITÉ FROIDE (0.37.0 B4e) — un desserrage n'est enacté que
                // s'il a été approuvé par l'ensemble EN VIGUEUR.
                crate::validations::cold_authority::enact_authorized(
                    &record.update,
                    record.approved_under.as_deref(),
                    current,
                )?;
                pms_config::notice_elapsed(
                    &record.update,
                    current,
                    record.tier,
                    record.announced_at_ms,
                    record.enact_after_ms,
                    now_ms,
                )
                .map_err(|short| {
                    if now_ms < record.enact_after_ms {
                        format!(
                            "governance enact: timelock not elapsed (now={now_ms}, enact_after={})",
                            record.enact_after_ms
                        )
                    } else {
                        format!(
                            "governance enact: the config changed since the proposal; this \
                             update now needs {}ms of notice from announcement \
                             (now={now_ms}, due={}) — re-propose it",
                            short.required_ms, short.due_ms
                        )
                    }
                })?;
                native_hr.plan(self, current, &record.update, &wb.id)
            };
            match self.store.apply_config_update_checked(
                &record.update,
                &wb.id,
                now_ms as i64,
                &notice_ok,
            ) {
                Ok(new_config) => {
                    native_hr.commit(self, &wb.id, &mut holder_reward_writes);
                    self.note_launch_profile_change(
                        was_closed.load(std::sync::atomic::Ordering::Relaxed),
                        &new_config,
                    )
                        .await;
                    transfer_limit_writes.first_seen.extend(
                        self.note_transfer_limits_change(
                            cooldown_before.load(std::sync::atomic::Ordering::Relaxed),
                            &new_config,
                        )
                        .await,
                    );
                }
                Err(pms_storage::ConfigApplyError::Refused(reason)) => {
                    return Ok(PutResult::Rejected(reason));
                }
                Err(e) => {
                    return Ok(PutResult::Rejected(format!(
                        "governance enact apply failed: {e}"
                    )));
                }
            }
            if let Err(e) = self.store.set_governance_status(
                proposal_id,
                pms_config::GovernanceStatus::Enacted,
                &wb.id,
            ) {
                tracing::warn!("governance status update failed: {e}");
            }
            tracing::info!(
                "🏛️ Governance proposal {} ENACTED (block {})",
                proposal_id,
                wb.id
            );
        }
        if let Some(PayloadEnvelope::Plain(PlainPayload::GovernanceCancel {
            proposal_id, ..
        })) = &payload
        {
            let record = match self.store.get_governance_proposal(proposal_id) {
                Ok(Some(r)) => r,
                Ok(None) => {
                    return Ok(PutResult::Rejected(format!(
                        "governance cancel: unknown proposal {proposal_id}"
                    )));
                }
                Err(e) => {
                    return Ok(PutResult::Rejected(format!(
                        "governance cancel lookup failed: {e}"
                    )));
                }
            };
            if record.status != pms_config::GovernanceStatus::Pending {
                return Ok(PutResult::Rejected(format!(
                    "governance cancel: proposal {proposal_id} not pending (status={})",
                    record.status.as_str()
                )));
            }
            if let Err(e) = self.store.set_governance_status(
                proposal_id,
                pms_config::GovernanceStatus::Cancelled,
                &wb.id,
            ) {
                return Ok(PutResult::Rejected(format!(
                    "governance cancel failed: {e}"
                )));
            }
            tracing::info!(
                "🏛️ Governance proposal {} CANCELLED (block {})",
                proposal_id,
                wb.id
            );
        }

        // 1.sft) Enregistrement d'une classe semi-fongible (SFT, spec semi-fungibles).
        // Le registre est la source de vérité des métadonnées + contraintes de mint ;
        // les soldes vivent dans le moteur UTXO (rien d'autre à appliquer ici).
        if let Some(PayloadEnvelope::Plain(PlainPayload::SftClassCreate(class))) = &payload {
            // Segment valide = [a-z0-9-], 1..=32 (collection / classe).
            let valid_seg = |s: &str| {
                !s.is_empty()
                    && s.len() <= 32
                    && s.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            };
            if !valid_seg(&class.collection_id) || !valid_seg(&class.class_id) {
                return Ok(PutResult::Rejected(
                    "sft class: collection_id/class_id must be [a-z0-9-]{1,32}".to_string(),
                ));
            }
            // L'asset_id DOIT être exactement "collection:class" (cohérence + namespace
            // collision-free : un token ne peut pas contenir ':').
            let expected_asset_id = format!("{}:{}", class.collection_id, class.class_id);
            if class.asset_id != expected_asset_id {
                return Ok(PutResult::Rejected(format!(
                    "sft class: asset_id must equal \"{expected_asset_id}\" (got \"{}\")",
                    class.asset_id
                )));
            }
            if class.name.trim().is_empty() || class.name.len() > 128 {
                return Ok(PutResult::Rejected(
                    "sft class: name required (1..=128 chars)".to_string(),
                ));
            }
            if class.decimals > 18 {
                return Ok(PutResult::Rejected(
                    "sft class: decimals must be <= 18".to_string(),
                ));
            }
            if let Some(ms) = &class.max_supply {
                // Doit être un décimal STRICTEMENT positif (parité avec
                // `validate_token_metadata` : un cap nul/négatif n'a pas de sens).
                match ms.parse::<rust_decimal::Decimal>() {
                    Ok(d) if d > rust_decimal::Decimal::ZERO => {}
                    _ => {
                        return Ok(PutResult::Rejected(
                            "sft class: max_supply must be a positive decimal".to_string(),
                        ));
                    }
                }
            }
            if class.creator.trim().is_empty() || class.mint_authority.trim().is_empty() {
                return Ok(PutResult::Rejected(
                    "sft class: creator and mint_authority required".to_string(),
                ));
            }
            if let Some(bps) = class.demurrage_bps_per_day {
                if bps > 10_000 {
                    return Ok(PutResult::Rejected(
                        "sft class: demurrage_bps_per_day must be <= 10000".to_string(),
                    ));
                }
            }
            // royalty de revente (2.7) : cap 10_000 bps + bénéficiaire non-vide.
            // Source unique partagée avec le registre token (register_token).
            if let Err(e) = pms_types::validate_royalty_fields(
                class.royalty_bps,
                class.royalty_beneficiary.as_deref(),
            ) {
                return Ok(PutResult::Rejected(format!("sft class: {e}")));
            }
            // sponsorisation du gaz (2.9) : format des montants + quotas non nuls.
            // Rejeté ICI pour un message de consensus précis, ET re-vérifié par
            // `put_sft_class` (invariant de store) — un écrivain futur qui
            // court-circuiterait cet arm ne peut pas corrompre le registre.
            if let Err(e) = pms_types::validate_sponsor_fields(
                class.gas_rate.as_deref(),
                class.sponsor_limits.as_ref(),
            ) {
                return Ok(PutResult::Rejected(format!("sft class: {e}")));
            }
            // ANTI-SQUAT de collection (protocole 2.8, Q4) — la 1ʳᵉ classe d'une
            // `collection_id` en fixe le propriétaire (`creator`) ; toute classe
            // suivante sous la même collection DOIT porter le MÊME `creator`. Sans
            // ça, N opérateurs indépendants pourraient squatter/polluer le
            // namespace collection d'un autre (`creator` étant fixé au wallet
            // custodial côté endpoint `/v1`). Durable (`sft_collections`, survit au
            // restart) PUIS claim RAM atomique (`try_claim_collection`, ferme la
            // course entre deux créations concurrentes du même préfixe neuf).
            let creator = class.creator.trim();
            match self.store.get_collection_owner(&class.collection_id) {
                Ok(Some(existing)) => {
                    // Déjà réclamée durablement (source de vérité, survit au restart) :
                    // même propriétaire OK, autre → squat rejeté. Pas de claim RAM ici —
                    // le RAM set n'est consulté que dans la branche `None` (course entre
                    // deux PREMIÈRES créations) ; une fois le durable écrit, on ne repasse
                    // plus jamais par `None` pour cette collection.
                    if !existing.eq_ignore_ascii_case(creator) {
                        return Ok(PutResult::Rejected(format!(
                            "sft collection '{}' is owned by another creator",
                            class.collection_id
                        )));
                    }
                }
                Ok(None) => {
                    // Pas encore réclamée durablement → claim RAM atomique (ferme la
                    // course entre deux premières créations concurrentes par des
                    // créateurs DIFFÉRENTS : `try_claim_collection` ne renvoie `Err`
                    // que si un AUTRE créateur détient déjà le claim → un seul gagnant).
                    if self
                        .dag
                        .try_claim_collection(&class.collection_id, creator)
                        .is_err()
                    {
                        return Ok(PutResult::Rejected(format!(
                            "sft collection '{}' is being claimed by another creator",
                            class.collection_id
                        )));
                    }
                    if let Err(e) = self
                        .store
                        .put_collection_owner(&class.collection_id, creator)
                    {
                        return Ok(PutResult::Rejected(format!(
                            "sft collection owner store failed: {e}"
                        )));
                    }
                }
                Err(e) => {
                    return Ok(PutResult::Rejected(format!(
                        "sft collection owner lookup failed: {e}"
                    )));
                }
            }
            // Unicité : une classe déjà enregistrée ne doit pas être écrasée
            // silencieusement (anti-overwrite, comme la gouvernance).
            match self.store.get_sft_class(&class.asset_id) {
                Ok(Some(_)) => {
                    return Ok(PutResult::Rejected(format!(
                        "sft class already exists: {}",
                        class.asset_id
                    )));
                }
                Ok(None) => {}
                Err(e) => {
                    return Ok(PutResult::Rejected(format!("sft class lookup failed: {e}")));
                }
            }
            if let Err(e) = self.store.put_sft_class(class) {
                return Ok(PutResult::Rejected(format!("sft class store failed: {e}")));
            }
            tracing::info!(
                "🎟️ SFT class registered: {} (\"{}\", block {})",
                class.asset_id,
                class.name,
                wb.id
            );
        }

        // 1.royalty) Mise à jour de la politique royalty d'un asset existant
        // (protocole 2.7). AUTORISÉE PAR LA CO-SIGNATURE DU BÉNÉFICIAIRE COURANT
        // (pas le coordinateur) : le Coordinator forge le bloc mais ne peut PAS
        // rediriger la royalty sans la signature de l'ayant droit actuel.
        if let Some(PayloadEnvelope::Plain(PlainPayload::RoyaltyUpdate {
            asset_id,
            royalty_bps,
            royalty_beneficiary,
            auth_pubkey_hex,
            auth_signature_b64,
        })) = &payload
        {
            // (a) Nouveaux champs validés (cap + bénéficiaire non-vide).
            if let Err(e) =
                pms_types::validate_royalty_fields(*royalty_bps, royalty_beneficiary.as_deref())
            {
                return Ok(PutResult::Rejected(format!("royalty update: {e}")));
            }
            // (b) Politique COURANTE (fail-closed) → autorisateur légitime =
            //     bénéficiaire explicite courant, à défaut le `creator`.
            let current_meta = match self.resolve_asset_metadata_strict(asset_id) {
                Ok(Some(m)) => m,
                Ok(None) => {
                    return Ok(PutResult::Rejected(format!(
                        "royalty update: asset not found: {asset_id}"
                    )));
                }
                Err(e) => return Ok(PutResult::Rejected(format!("royalty update lookup: {e}"))),
            };
            let current_authorizer = current_meta
                .royalty_beneficiary
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| current_meta.creator.as_str());
            // (c) La signature DOIT porter sur EXACTEMENT ce changement (asset +
            //     nouvelle politique + network_id), ET provenir de l'autorisateur
            //     courant. Anti-forge + anti-replay (un ancien bénéficiaire n'est
            //     plus l'autorisateur courant → sa signature rejouée échoue).
            // La signature commit à la VERSION COURANTE (anti-replay : une sig
            // capturée sur-DAG devient invalide dès qu'un changement fait avancer
            // `royalty_version`).
            let consumed_version = current_meta.royalty_version;
            let next_version = consumed_version.saturating_add(1);
            let msg = pms_types::royalty_update_signing_message(
                &self.wire_meta.network_id,
                asset_id,
                *royalty_bps,
                royalty_beneficiary.as_deref(),
                consumed_version,
            );
            if crate::validations::signature::verify_detached_signature(
                msg.as_bytes(),
                auth_pubkey_hex,
                auth_signature_b64,
            )
            .is_err()
            {
                return Ok(PutResult::Rejected(
                    "royalty update: invalid authorization signature".to_string(),
                ));
            }
            if !crate::validations::ownership::unlock_matches_address(
                auth_pubkey_hex,
                current_authorizer,
            ) {
                return Ok(PutResult::Rejected(
                    "royalty update: signer is not the current royalty beneficiary".to_string(),
                ));
            }
            // (d) Écriture sur le registre correspondant, dans le MÊME ordre de
            //     résolution que la lecture (audit A4/C3 : token d'abord, puis
            //     classe SFT — cf. `resolve_asset_metadata_strict`). Aligner les
            //     deux ordres garantit que l'entrée écrite est EXACTEMENT celle
            //     qui a servi à autoriser le changement (version + autorisateur),
            //     même dans le cas dégénéré où les deux namespaces coexisteraient.
            //     Namespace `:` mutuellement exclusif ; refus si introuvable.
            match self.store.get_token(asset_id) {
                Ok(Some(mut meta)) => {
                    meta.royalty_bps = *royalty_bps;
                    meta.royalty_beneficiary = royalty_beneficiary.clone();
                    meta.royalty_version = next_version; // anti-replay : monotone
                    if let Err(e) = self.store.put_token(&meta) {
                        return Ok(PutResult::Rejected(format!("royalty update store: {e}")));
                    }
                    tracing::info!(
                        "👑 Royalty updated (token {}): {:?} bps → {:?} v{} (block {})",
                        asset_id,
                        royalty_bps,
                        royalty_beneficiary,
                        next_version,
                        wb.id
                    );
                }
                Ok(None) => match self.store.get_sft_class(asset_id) {
                    Ok(Some(mut class)) => {
                        class.royalty_bps = *royalty_bps;
                        class.royalty_beneficiary = royalty_beneficiary.clone();
                        class.royalty_version = next_version; // anti-replay : monotone
                        if let Err(e) = self.store.put_sft_class(&class) {
                            return Ok(PutResult::Rejected(format!("royalty update store: {e}")));
                        }
                        tracing::info!(
                            "👑 Royalty updated (SFT class {}): {:?} bps → {:?} v{} (block {})",
                            asset_id,
                            royalty_bps,
                            royalty_beneficiary,
                            next_version,
                            wb.id
                        );
                    }
                    Ok(None) => {
                        return Ok(PutResult::Rejected(format!(
                            "royalty update: asset not found: {asset_id}"
                        )));
                    }
                    Err(e) => {
                        return Ok(PutResult::Rejected(format!("royalty update lookup: {e}")));
                    }
                },
                Err(e) => {
                    return Ok(PutResult::Rejected(format!("royalty update lookup: {e}")));
                }
            }
        }

        // 1.sponsor) Mise à jour de la politique de sponsorisation du gaz d'un
        // asset existant (protocole 2.9). AUTORISÉE PAR LA SIGNATURE DU
        // `creator` (pas le coordinateur) : la politique engage l'argent du
        // pool de sponsorisation, qui appartient à celui qui l'approvisionne.
        // Le Coordinator forge le bloc mais ne peut ni ouvrir le pool d'un
        // émetteur au spam, ni couper son service. Modèle exact de
        // `RoyaltyUpdate` — dont il partage la discipline : lecture de la
        // politique COURANTE fail-closed, signature liée à la version courante,
        // écriture dans le MÊME ordre de résolution que la lecture.
        if let Some(PayloadEnvelope::Plain(PlainPayload::SponsorPolicyUpdate {
            asset_id,
            gas_sponsor_mode,
            gas_rate,
            sponsor_limits,
            auth_pubkey_hex,
            auth_signature_b64,
        })) = &payload
        {
            // (a) Format des montants (source unique, partagée avec le registre).
            //     Renvoie le taux DÉJÀ parsé — le couloir (c) le réutilise tel
            //     quel, au lieu de re-parser la chaîne et de devoir inventer un
            //     repli sur l'échec.
            let parsed_rate = match pms_types::validate_sponsor_fields(
                gas_rate.as_deref(),
                sponsor_limits.as_ref(),
            ) {
                Ok(r) => r,
                Err(e) => return Ok(PutResult::Rejected(format!("sponsor policy: {e}"))),
            };

            // (b) Politique COURANTE, fail-closed : un asset inconnu ou une
            // erreur de store REJETTE, jamais un "None" silencieux.
            let current_meta = match self.resolve_asset_metadata_strict(asset_id) {
                Ok(Some(m)) => m,
                Ok(None) => {
                    return Ok(PutResult::Rejected(format!(
                        "sponsor policy: asset not found: {asset_id}"
                    )));
                }
                Err(e) => {
                    return Ok(PutResult::Rejected(format!("sponsor policy lookup: {e}")));
                }
            };

            // (c) Couloir gouverné. MÊME fonction que le handler
            // (`RuntimeConfig::check_gas_rate_corridor`) : le consensus ne fait
            // jamais confiance à la couche HTTP, mais les deux DOIVENT appliquer
            // exactement la même règle. Message public volontairement vague
            // (anti-enumeration de la config) ; le détail est loggé.
            if parsed_rate.is_some()
                && let Err(reason) = self
                    .store
                    .get_runtime_config()
                    .unwrap_or_default()
                    .check_gas_rate_corridor(parsed_rate)
            {
                tracing::warn!("sponsor policy rejected for {asset_id}: {reason}");
                return Ok(PutResult::Rejected(format!(
                    "sponsor policy: gas_rate outside the governed corridor: {asset_id}"
                )));
            }

            // (d) Signature du `creator` sur EXACTEMENT ce changement, à la
            // version courante. `sponsor_version` est un compteur DISTINCT de
            // `royalty_version` : les deux politiques ont des autorisateurs
            // différents et ne doivent pas s'invalider mutuellement.
            let consumed_version = current_meta.sponsor_version;
            let next_version = consumed_version.saturating_add(1);
            let msg = pms_types::sponsor_policy_update_signing_message(
                &self.wire_meta.network_id,
                asset_id,
                *gas_sponsor_mode,
                gas_rate.as_deref(),
                sponsor_limits.as_ref(),
                consumed_version,
            );
            if crate::validations::signature::verify_detached_signature(
                msg.as_bytes(),
                auth_pubkey_hex,
                auth_signature_b64,
            )
            .is_err()
            {
                return Ok(PutResult::Rejected(
                    "sponsor policy: invalid authorization signature".into(),
                ));
            }
            if !crate::validations::ownership::unlock_matches_address(
                auth_pubkey_hex,
                &current_meta.creator,
            ) {
                return Ok(PutResult::Rejected(
                    "sponsor policy: signer is not the asset creator".into(),
                ));
            }

            // (e) Écriture registre, MÊME ordre de résolution que la lecture
            // (token puis classe SFT) : l'entrée mutée est prouvablement celle
            // qui a autorisé le changement.
            match self.store.get_token(asset_id) {
                Ok(Some(mut meta)) => {
                    meta.gas_sponsor_mode = *gas_sponsor_mode;
                    meta.gas_rate = gas_rate.clone();
                    meta.sponsor_limits = sponsor_limits.clone();
                    meta.sponsor_version = next_version; // anti-replay : monotone
                    if let Err(e) = self.store.put_token(&meta) {
                        return Ok(PutResult::Rejected(format!("sponsor policy store: {e}")));
                    }
                    tracing::info!(
                        "⛽ Sponsor policy updated (token {}): mode={:?} rate={:?} v{} (block {})",
                        asset_id,
                        gas_sponsor_mode,
                        gas_rate,
                        next_version,
                        wb.id
                    );
                }
                Ok(None) => match self.store.get_sft_class(asset_id) {
                    Ok(Some(mut class)) => {
                        class.gas_sponsor_mode = *gas_sponsor_mode;
                        class.gas_rate = gas_rate.clone();
                        class.sponsor_limits = sponsor_limits.clone();
                        class.sponsor_version = next_version;
                        if let Err(e) = self.store.put_sft_class(&class) {
                            return Ok(PutResult::Rejected(format!("sponsor policy store: {e}")));
                        }
                        tracing::info!(
                            "⛽ Sponsor policy updated (SFT class {}): mode={:?} rate={:?} v{} (block {})",
                            asset_id,
                            gas_sponsor_mode,
                            gas_rate,
                            next_version,
                            wb.id
                        );
                    }
                    Ok(None) => {
                        return Ok(PutResult::Rejected(format!(
                            "sponsor policy: asset not found: {asset_id}"
                        )));
                    }
                    Err(e) => {
                        return Ok(PutResult::Rejected(format!("sponsor policy lookup: {e}")));
                    }
                },
                Err(e) => {
                    return Ok(PutResult::Rejected(format!("sponsor policy lookup: {e}")));
                }
            }
        }

        // 1.holder) Politique de récompense aux détenteurs d'un actif custom
        // (0.40.0 B3b) — autorisée par la signature du `creator`, sous le
        // couloir du ledger, effet au début de la période suivante. Cf.
        // `net_adapter::holder_rewards`.
        if let Some(PayloadEnvelope::Plain(PlainPayload::HolderRewardPolicySet {
            asset_id,
            day,
            valid_until_day,
            policy,
            auth_pubkey_hex,
            auth_signature_b64,
        })) = &payload
        {
            let input = super::holder_rewards::HolderRewardPolicyInput {
                asset_id,
                day: *day,
                valid_until_day: *valid_until_day,
                policy: policy.as_ref(),
                auth_pubkey_hex,
                auth_signature_b64,
            };
            match self.apply_holder_reward_policy_set(input, &wb.id).await {
                Ok(plan) => holder_reward_plan = Some(plan),
                Err(reason) => return Ok(PutResult::Rejected(reason)),
            }
        }

        // 1.allowlist) Mise à jour de l'allowlist de sponsorisation (2.9 P4b).
        // Même modèle d'autorité que la politique ci-dessus — l'allowlist décide
        // QUI dépense la réserve, donc elle appartient au `creator`. Elle partage
        // le compteur `sponsor_version` : politique et allowlist s'invalident
        // mutuellement, ce qui est VOULU. Deux autorisations préparées en
        // parallèle par le même émetteur ne doivent pas pouvoir s'appliquer
        // toutes les deux — la seconde a été signée sur un état qui n'existe plus.
        if let Some(PayloadEnvelope::Plain(PlainPayload::SponsorAllowlistUpdate {
            asset_id,
            add,
            remove,
            auth_pubkey_hex,
            auth_signature_b64,
        })) = &payload
        {
            // (a) Rien à faire = rejet. Un bloc vide consommerait une version et
            // invaliderait les autorisations en vol pour zéro effet : c'est un
            // vecteur de déni de service gratuit contre l'émetteur.
            if add.is_empty() && remove.is_empty() {
                return Ok(PutResult::Rejected(
                    "sponsor allowlist: empty update".into(),
                ));
            }

            // (b) Politique COURANTE, fail-closed (même discipline que 1.sponsor).
            let current_meta = match self.resolve_asset_metadata_strict(asset_id) {
                Ok(Some(m)) => m,
                Ok(None) => {
                    return Ok(PutResult::Rejected(format!(
                        "sponsor allowlist: asset not found: {asset_id}"
                    )));
                }
                Err(e) => {
                    return Ok(PutResult::Rejected(format!(
                        "sponsor allowlist lookup: {e}"
                    )));
                }
            };

            // (c) Signature du `creator` sur EXACTEMENT ces deux listes, à la
            // version courante. Vérifiée sur les adresses BRUTES, avant toute
            // normalisation : normaliser d'abord ferait vérifier autre chose que
            // ce qui a été signé.
            let consumed_version = current_meta.sponsor_version;
            let next_version = consumed_version.saturating_add(1);
            let msg = pms_types::sponsor_allowlist_update_signing_message(
                &self.wire_meta.network_id,
                asset_id,
                add,
                remove,
                consumed_version,
            );
            if crate::validations::signature::verify_detached_signature(
                msg.as_bytes(),
                auth_pubkey_hex,
                auth_signature_b64,
            )
            .is_err()
            {
                return Ok(PutResult::Rejected(
                    "sponsor allowlist: invalid authorization signature".into(),
                ));
            }
            if !crate::validations::ownership::unlock_matches_address(
                auth_pubkey_hex,
                &current_meta.creator,
            ) {
                return Ok(PutResult::Rejected(
                    "sponsor allowlist: signer is not the asset creator".into(),
                ));
            }

            // (d) Application. `remove` est traité APRÈS `add` : une adresse
            // présente dans les deux listes finit RETIRÉE. C'est le repli sûr —
            // en cas de requête contradictoire, on refuse de dépenser plutôt que
            // d'ouvrir la réserve.
            for addr in add {
                let identity = crate::validations::ownership::address_identity(addr);
                if let Err(e) = self.store.set_sponsor_allowed(asset_id, &identity, true) {
                    return Ok(PutResult::Rejected(format!("sponsor allowlist store: {e}")));
                }
            }
            for addr in remove {
                let identity = crate::validations::ownership::address_identity(addr);
                if let Err(e) = self.store.set_sponsor_allowed(asset_id, &identity, false) {
                    return Ok(PutResult::Rejected(format!("sponsor allowlist store: {e}")));
                }
            }

            // (e) Avance de version, MÊME ordre de résolution que la lecture.
            let bumped = match self.store.get_token(asset_id) {
                Ok(Some(mut meta)) => {
                    meta.sponsor_version = next_version;
                    self.store.put_token(&meta).map(|_| true)
                }
                Ok(None) => match self.store.get_sft_class(asset_id) {
                    Ok(Some(mut class)) => {
                        class.sponsor_version = next_version;
                        self.store.put_sft_class(&class).map(|_| true)
                    }
                    Ok(None) => Ok(false),
                    Err(e) => Err(e),
                },
                Err(e) => Err(e),
            };
            match bumped {
                Ok(true) => {}
                // L'asset a été résolu en (b) puis a disparu : incohérent, on
                // rejette plutôt que de laisser une allowlist mutée avec une
                // version non avancée (la signature resterait rejouable).
                Ok(false) => {
                    return Ok(PutResult::Rejected(format!(
                        "sponsor allowlist: asset vanished mid-apply: {asset_id}"
                    )));
                }
                Err(e) => {
                    return Ok(PutResult::Rejected(format!("sponsor allowlist store: {e}")));
                }
            }
            tracing::info!(
                "⛽ Sponsor allowlist updated ({asset_id}): +{} -{} v{next_version} (block {})",
                add.len(),
                remove.len(),
                wb.id
            );
        }

        // ─── AcceptorUpdate (protocole 2.10 P3) : registre des accepteurs ───
        // L'autorité (coordinator-only) est déjà vérifiée par
        // `validate_payload_authority` en amont ; ici on APPLIQUE.
        //
        // Le registre est un index de lecture rapide reconstruit depuis les
        // blocs — la source de vérité reste le DAG, donc l'écriture est
        // idempotente et un re-gossip ou un replay au boot est sans effet de bord.
        if let Some(PayloadEnvelope::Plain(PlainPayload::AcceptorUpdate {
            ref add,
            ref remove,
            ..
        })) = payload
        {
            // ── Plafond gouverné (2.10 P5) ─────────────────────────────────
            // Calculé sur l'ensemble RÉSULTANT, et **avant toute écriture** :
            // rejeter après avoir écrit laisserait le registre muté par un bloc
            // refusé. C'est la différence avec les autres arms de ce fichier,
            // qui écrivent puis rejettent — ici l'ordre compte, parce que le
            // plafond est précisément la garantie qu'on ne veut pas voir
            // contournée par un échec partiel.
            //
            // Le plafond ne mord qu'en mode restreint : hors boucle fermée, le
            // registre ne contraint rien, donc le borner n'aurait aucun sens.
            let cfg = self.store.get_runtime_config().unwrap_or_default();
            if cfg.restricted_mode {
                if let Some(max) = cfg.max_acceptors {
                    let mut resulting: std::collections::HashSet<String> =
                        match self.store.list_acceptors() {
                            Ok(v) => v.into_iter().collect(),
                            // Fail-closed : sans pouvoir compter, on refuse d'élargir.
                            Err(e) => {
                                return Ok(PutResult::Rejected(format!(
                                    "acceptor cap: registry read failed: {e}"
                                )));
                            }
                        };
                    for addr in add {
                        resulting.insert(crate::validations::ownership::address_identity(addr));
                    }
                    for addr in remove {
                        resulting.remove(&crate::validations::ownership::address_identity(addr));
                    }
                    if resulting.len() as u64 > u64::from(max) {
                        return Ok(PutResult::Rejected(format!(
                            "acceptor cap exceeded: {} acceptors would exceed max_acceptors={max} \
                             (raising the cap is a Constitution-tier governance change)",
                            resulting.len()
                        )));
                    }
                }
            }

            // `remove` APRÈS `add` : une identité présente dans les deux listes
            // finit RETIRÉE. Repli fail-closed — face à une demande
            // contradictoire, on préfère un accepteur en moins qu'en trop.
            for addr in add {
                let identity = crate::validations::ownership::address_identity(addr);
                if let Err(e) = self.store.set_acceptor(&identity, true) {
                    return Ok(PutResult::Rejected(format!("acceptor store: {e}")));
                }
            }
            for addr in remove {
                let identity = crate::validations::ownership::address_identity(addr);
                if let Err(e) = self.store.set_acceptor(&identity, false) {
                    return Ok(PutResult::Rejected(format!("acceptor store: {e}")));
                }
            }
            tracing::info!(
                "🏪 Acceptor registry updated: +{} -{} (block {})",
                add.len(),
                remove.len(),
                wb.id
            );
        }

        // ─── AssetTransferPolicySet (2.10 P4) : gravure à sens unique ───────
        // Migration explicite d'un actif né OUVERT vers la politique restreinte.
        // Trois refus, dans cet ordre : actif inconnu, signature invalide,
        // signataire ≠ `creator`, actif DÉJÀ gravé.
        if let Some(PayloadEnvelope::Plain(PlainPayload::AssetTransferPolicySet {
            ref asset_id,
            ref auth_pubkey_hex,
            ref auth_signature_b64,
        })) = payload
        {
            let current = match self.resolve_asset_metadata_strict(asset_id) {
                Ok(Some(m)) => m,
                Ok(None) => {
                    return Ok(PutResult::Rejected(format!(
                        "transfer policy: asset not found: {asset_id}"
                    )));
                }
                Err(e) => {
                    return Ok(PutResult::Rejected(format!(
                        "transfer policy: asset lookup: {e}"
                    )));
                }
            };
            // Déjà gravé ⇒ refus. C'est ce qui rend l'opération une GRAVURE et
            // non une bascule : appliquée deux fois, la seconde n'a pas lieu.
            // Un rejeu de la signature capturée sur-DAG meurt donc ici, sans
            // qu'un compteur anti-replay soit nécessaire.
            if current.transfer_policy.is_acceptors_only() {
                return Ok(PutResult::Rejected(format!(
                    "transfer policy: already engraved (irreversible): {asset_id}"
                )));
            }
            let msg = pms_types::asset_transfer_policy_signing_message(
                &self.wire_meta.network_id,
                asset_id,
            );
            if crate::validations::signature::verify_detached_signature(
                msg.as_bytes(),
                auth_pubkey_hex,
                auth_signature_b64,
            )
            .is_err()
            {
                return Ok(PutResult::Rejected(
                    "transfer policy: invalid authorization signature".to_string(),
                ));
            }
            if !crate::validations::ownership::unlock_matches_address(
                auth_pubkey_hex,
                &current.creator,
            ) {
                return Ok(PutResult::Rejected(
                    "transfer policy: signer is not the asset creator".to_string(),
                ));
            }

            // Écriture, MÊME ordre de résolution que la lecture (token puis SFT).
            let written = match self.store.get_token(asset_id) {
                Ok(Some(mut meta)) => {
                    meta.transfer_policy = pms_types::TransferPolicy::AcceptorsOnly;
                    self.store.put_token(&meta).map(|_| true)
                }
                Ok(None) => match self.store.get_sft_class(asset_id) {
                    Ok(Some(mut class)) => {
                        class.transfer_policy = pms_types::TransferPolicy::AcceptorsOnly;
                        self.store.put_sft_class(&class).map(|_| true)
                    }
                    Ok(None) => Ok(false),
                    Err(e) => Err(e),
                },
                Err(e) => Err(e),
            };
            match written {
                Ok(true) => {}
                Ok(false) => {
                    return Ok(PutResult::Rejected(format!(
                        "transfer policy: asset vanished mid-apply: {asset_id}"
                    )));
                }
                Err(e) => {
                    return Ok(PutResult::Rejected(format!("transfer policy store: {e}")));
                }
            }
            tracing::info!(
                "🔒 Transfer policy engraved AcceptorsOnly on {asset_id} (block {})",
                wb.id
            );
        }

        // 1.compliance) Apply compliance registry operations (Freeze / Unfreeze / Seize / Reverse)
        if let Some(PayloadEnvelope::Plain(PlainPayload::Freeze {
            ref address,
            ref reason,
        })) = payload
        {
            if let Err(e) = self.store.freeze_address(address, &wb.id, reason) {
                return Ok(PutResult::Rejected(format!("Freeze failed: {e}")));
            }
            tracing::info!("🔒 Account frozen: {} (block {})", address, wb.id);
        }
        if let Some(PayloadEnvelope::Plain(PlainPayload::Unfreeze {
            ref address,
            ref reason,
            ..
        })) = payload
        {
            if let Err(e) = self.store.unfreeze_address(address) {
                return Ok(PutResult::Rejected(format!("Unfreeze failed: {e}")));
            }
            if let Err(e) = self.store.log_compliance_action(
                "unfreeze",
                &wb.id,
                Some(address),
                &serde_json::json!({ "reason": reason }),
            ) {
                tracing::warn!("Compliance log failed: {e}");
            }
            tracing::info!("🔓 Account unfrozen: {} (block {})", address, wb.id);
        }
        if let Some(PayloadEnvelope::Plain(PlainPayload::Seize {
            ref from_address,
            ref reason,
            ..
        })) = payload
        {
            if let Err(e) = self.store.log_compliance_action(
                "seize",
                &wb.id,
                Some(from_address),
                &serde_json::json!({ "reason": reason }),
            ) {
                tracing::warn!("Compliance log failed: {e}");
            }
            tracing::info!("⚖️ Assets seized from: {} (block {})", from_address, wb.id);
        }
        if let Some(PayloadEnvelope::Plain(PlainPayload::Reverse {
            ref original_block_id,
            ref reason,
            ..
        })) = payload
        {
            if let Err(e) = self.store.log_compliance_action(
                "reverse",
                &wb.id,
                None,
                &serde_json::json!({ "reason": reason, "original_block_id": original_block_id }),
            ) {
                tracing::warn!("Compliance log failed: {e}");
            }
            tracing::info!(
                "↩️ Transaction reversed: {} (block {})",
                original_block_id,
                wb.id
            );
        }

        // 1.rotation) CoordinatorKeyRotate validation + record (audit
        // item 8, v0.7.4). The block must be signed by the **current**
        // coordinator key (not just any key in the grace window) and
        // its `old_pk` field must match that current key — this
        // prevents an attacker holding a still-in-grace old_pk from
        // chaining a fresh rotation to keep authority indefinitely.
        if let Some(PayloadEnvelope::Plain(PlainPayload::CoordinatorKeyRotate {
            ref old_pk,
            ref new_pk,
            grace_window_seconds,
            ..
        })) = payload
        {
            let current_pk = self
                .key_rotation_state
                .read()
                .current_pk()
                .map(|s| s.to_string());
            let signer = wb.signer_pk_hex.trim().to_string();
            let declared_old = old_pk.trim().to_string();

            // Reject if no current pk is known (pure dev mode without
            // a coordinator key configured) — rotation only makes sense
            // when a key was bootstrapped.
            let Some(current) = current_pk else {
                return Ok(PutResult::Rejected(
                    "CoordinatorKeyRotate: no bootstrap coordinator key configured; rotation requires an initial key".into(),
                ));
            };
            // Rotation ordinaire : signée par la clé courante. Rotation de
            // récupération (B4e §4.4) : signée par `new_pk`, approuvée par
            // l'autorité froide (vérifié en 1.w'), et révoque l'ancienne clé
            // au bloc même.
            if recovery_rotation {
                if grace_window_seconds != 0 {
                    return Ok(PutResult::Rejected(
                        "CoordinatorKeyRotate: a recovery rotation must revoke the old key at once (grace_window_seconds = 0)".into(),
                    ));
                }
            } else if !signer.eq_ignore_ascii_case(&current) {
                return Ok(PutResult::Rejected(format!(
                    "CoordinatorKeyRotate: must be signed by the current coordinator key {} (got {})",
                    current, signer
                )));
            }
            if !declared_old.eq_ignore_ascii_case(&current) {
                return Ok(PutResult::Rejected(format!(
                    "CoordinatorKeyRotate: old_pk field {} does not match current coordinator key {}",
                    declared_old, current
                )));
            }
            if new_pk.trim().is_empty() || new_pk.trim().eq_ignore_ascii_case(&current) {
                return Ok(PutResult::Rejected(
                    "CoordinatorKeyRotate: new_pk must be non-empty and differ from current".into(),
                ));
            }

            // Persist the rotation. We do this BEFORE inserting the
            // block into the DAG so a failure here aborts the persist
            // entirely — the block will be rejected, never half-applied.
            let record = KeyRotationRecord {
                old_pk: current.clone(),
                new_pk: new_pk.trim().to_string(),
                applied_at_block_id: wb.id.clone(),
                applied_at_ts_ms: now_ms_for_signers,
                grace_window_seconds,
            };
            if let Err(e) = self.store.record_key_rotation(&record) {
                tracing::error!(
                    target = "key_rotation",
                    error = %e,
                    "Failed to persist key rotation record — block REJECTED"
                );
                return Ok(PutResult::Rejected(format!(
                    "CoordinatorKeyRotate: failed to persist history: {e}"
                )));
            }
            // Refresh the in-RAM cache so subsequent blocks in this
            // process see the new authority immediately.
            self.refresh_key_rotation_state();
            tracing::warn!(
                target = "key_rotation",
                block_id = %wb.id,
                old_pk = %record.old_pk,
                new_pk = %record.new_pk,
                grace_window_seconds,
                "🔑 Coordinator key rotated"
            );
        }

        // NOTE: les contrôles structurels de parents (uniques, min-parents,
        // single-writer) ET l'existence des parents ont été hissés en section
        // `1.pre` (audit A1) — ils DOIVENT précéder les arms mutateurs `1.*`
        // ci-dessus. Ne pas les ré-appliquer ici (double exécution inutile).

        // ============================================================
        // 3) RECONSTRUCTION DU Block (objet RAM) POUR LA VALIDATION DAG
        // ============================================================
        //
        // A ce stade:
        //   - header ok (reseau, signature, PoW)
        //   - payload JSON parse (ou None)
        //   - contraintes structurelles + existence des parents faites (1.pre)
        //
        // On peut donc construire un Block propre et coherent.
        let block = Block {
            id: wb.id.clone(),
            parents: wb.parents.clone(),
            payload: payload.clone(),
            nonce: wb.nonce,
            metadata: None, // Les blocs recus du reseau n'ont pas de metadata
            signer_pk: Some(wb.signer_pk_hex.clone()).filter(|s| !s.is_empty()),
            signature: Some(wb.signature_hex.clone()).filter(|s| !s.is_empty()),
        };

        // ============================================================
        // 4) VALIDATION DAG PROFONDE (UTXO, double-spend, regles metier)
        // ============================================================
        //
        // Important: on ne modifie pas le DAG ici, on fait juste les checks.
        // L'existence + la structure des parents sont déjà validées en 1.pre
        // (hissées avant les arms mutateurs, audit A1). Reste ici la validation
        // UTXO (double-spend, montants, conservation) pour les payloads à tx.
        // ============================================================

        // ── Jour du DAG (0.35.0 A6) ─────────────────────────────────────
        // Strictement croissant, jamais en avance de plus de 5 min sur notre
        // horloge (rejouer l'historique plus tard ne fait que relâcher cette
        // borne). Le verrou d'écriture du jour est tenu jusqu'à l'application :
        // aucun transfert n'est compté à cheval sur deux jours.
        let mut chain_day_guard: Option<(crate::transfer_limits::DayGuard, u64)> = None;
        if let Some(PayloadEnvelope::Plain(PlainPayload::ChainDay { day })) = &payload {
            let guard = self.transfer_limits.lock_day().await;
            let current = self.transfer_limits.chain_day();
            let latest =
                pms_config::latest_admissible_chain_day(now_ms_for_signers.max(0) as u64);
            if *day <= current {
                return Ok(PutResult::Rejected(format!(
                    "chain day must advance (current {current}, got {day})"
                )));
            }
            if *day > latest {
                return Ok(PutResult::Rejected(format!(
                    "chain day {day} is in the future (latest admissible {latest})"
                )));
            }
            chain_day_guard = Some((guard, *day));
        }

        // 4.new) Validation UTXO Async (Sharding Phase 4)
        //
        // AUDIT C-1/C-2/H-3 (v0.9.0): la validation est INCONDITIONNELLE —
        // elle ne dépend plus de `policy.skip_utxo_checks` (ce flag ne pilote
        // plus que le chemin sync legacy de `validate_block`). Le hot path
        // vérifie désormais l'AUTORISATION complète de la dépense :
        //   - signatures de transaction (unlocks) sur le message canonique
        //     `{network_id, inputs, outputs, fee}` (C-2),
        //   - binding pubkey ↔ adresse propriétaire de chaque UTXO dépensé (C-1),
        //   - appariement strict input[i] ↔ unlock[i],
        //   - fee sanity + conservation stricte par asset (M-7),
        //   - existence des inputs + anti double-spend.
        let t_utxo_val_start = std::time::Instant::now();
        // Horloge UNIQUE du bloc : la même valeur sert à la validation
        // temporelle (time-lock, demurrage) ET à l'estampillage `created_at`
        // des UTXOs créés — toute divergence fausserait le calcul de décote.
        let now_ms = now_ms_for_signers.max(0) as u64;
        if let Some(PayloadEnvelope::Plain(PlainPayload::TxUtxo(tx))) = &block.payload {
            // SOURCE UNIQUE de validation TxUtxo (validate_transaction_full +
            // gel compliance inputs/outputs), partagée avec les handlers de
            // payload CHIFFRÉ via `validate_txutxo_full` — pour qu'aucun contrôle
            // ne puisse exister sur un chemin et manquer sur l'autre (audit
            // 2026-06, cause A). Mêmes messages de rejet qu'avant.
            if let Err(e) = self.validate_plain_txutxo(tx, policy, now_ms).await {
                return Ok(PutResult::Rejected(e.detail));
            }

            // ── Gaz sponsorisé (protocole 2.9) ─────────────────────────────
            // Une transaction qui déplace un actif custom sponsorisé et dont
            // l'utilisateur n'a rien brûlé fait payer la RÉSERVE de l'émetteur.
            // Le consensus re-dérive tout — asset, assiette, frais attendu — et
            // vérifie que la réserve peut couvrir AVANT d'accepter le bloc.
            match self.resolve_sponsored_charge(tx, policy).await {
                Ok(Some(charge)) => {
                    match self
                        .lock_and_precheck_sponsor_pool(&charge.asset_id, charge.fee, now_ms as i64)
                        .await
                    {
                        Ok(guard) => {
                            sponsor_pool_guard = Some(guard);
                            sponsor_charge = Some(charge);
                        }
                        Err(reason) => return Ok(PutResult::Rejected(reason)),
                    }
                }
                Ok(None) => {}
                Err(reason) => return Ok(PutResult::Rejected(reason)),
            }
        }
        // ─── SponsorDeposit (protocole 2.9) : approvisionnement de la réserve ───
        // Réutilise la MÊME validation UTXO que TxUtxo (signatures, ownership,
        // conservation, compliance) : le déposant signe ses propres inputs, donc
        // personne ne peut déposer l'argent d'un tiers. Le montant crédité est
        // RE-DÉRIVÉ des outputs, jamais lu d'un champ déclaré.
        if let Some(PayloadEnvelope::Plain(PlainPayload::SponsorDeposit { asset_id, tx })) =
            &block.payload
        {
            // (a) L'asset doit exister — fail-closed : une erreur de store REJETTE,
            //     jamais un "None" silencieux qui créerait un pool orphelin.
            match self.resolve_asset_metadata_strict(asset_id) {
                Ok(Some(_)) => {}
                Ok(None) => {
                    return Ok(PutResult::Rejected(format!(
                        "sponsor deposit: asset not found: {asset_id}"
                    )));
                }
                Err(e) => {
                    return Ok(PutResult::Rejected(format!("sponsor deposit lookup: {e}")));
                }
            }

            if let Err(e) = self.validate_plain_txutxo(tx, policy, now_ms).await {
                return Ok(PutResult::Rejected(e.detail));
            }

            // (b) Montant crédité = somme des outputs NATIFS vers la réserve.
            let reserve = pms_types::sponsor_pool_address(asset_id);
            let mut credited = rust_decimal::Decimal::ZERO;
            for out in tx.outputs.iter().filter(|o| o.asset_id.is_none()) {
                if out.address == reserve {
                    match rust_decimal::Decimal::from_str_exact(&out.amount) {
                        Ok(v) => credited += v,
                        Err(_) => {
                            return Ok(PutResult::Rejected(
                                "sponsor deposit: malformed output amount".into(),
                            ));
                        }
                    }
                }
            }
            if credited <= rust_decimal::Decimal::ZERO {
                return Ok(PutResult::Rejected(format!(
                    "sponsor deposit: no native output to the reserve of {asset_id}"
                )));
            }

            // (c) Anti-dissimulation : hors réserve, un output natif ne peut
            //     revenir qu'au DÉPOSANT (son change). Sans ce garde, un dépôt
            //     pourrait emballer un transfert ordinaire et lui faire éviter la
            //     facturation du gaz — le payload serait un tunnel.
            //     Le dépensier est identifié par IDENTITÉ d'adresse (les formes
            //     hex et bech32m d'une même clé collapsent, cf. v0.32.0).
            let spender_id = match self.utxos.get(&tx.inputs[0].out).await {
                Some(o) => crate::validations::ownership::address_identity(&o.address),
                None => {
                    // `validate_plain_txutxo` a déjà prouvé que tous les inputs
                    // existent ; ce bras est donc inatteignable, mais on refuse
                    // plutôt que de supposer.
                    return Ok(PutResult::Rejected(
                        "sponsor deposit: spender input vanished".into(),
                    ));
                }
            };
            for out in tx.outputs.iter().filter(|o| o.asset_id.is_none()) {
                if out.address != reserve
                    && crate::validations::ownership::address_identity(&out.address) != spender_id
                {
                    return Ok(PutResult::Rejected(
                        "sponsor deposit: native output to a third party (only reserve + change allowed)"
                            .into(),
                    ));
                }
            }

            // (d) Lock par asset AVANT de lire le solde, tenu jusqu'à l'apply :
            //     sans lui, deux dépôts concurrents du même asset liraient le
            //     même `deposited` et l'un des deux crédits serait perdu.
            //     `.clone()` avant `.await` — sinon on tiendrait un guard de
            //     shard DashMap à travers un point d'await (deadlock).
            let lock_arc = self
                .sponsor_pool_locks
                .entry(asset_id.clone())
                .or_insert_with(|| std::sync::Arc::new(tokio::sync::Mutex::new(())))
                .clone();
            sponsor_pool_guard = Some(lock_arc.lock_owned().await);
            sponsor_deposit = Some((asset_id.clone(), credited));
        }
        // ─── SponsorSettle (protocole 2.9) : burn de la dette de la réserve ───
        // Coordinator-only, sans `unlocks` (personne ne détient la clé d'une
        // adresse `spool1…`). Le consensus RE-DÉRIVE le montant à brûler depuis
        // le compteur du pool — un montant déclaré serait un vecteur de vol.
        if let Some(PayloadEnvelope::Plain(PlainPayload::SponsorSettle {
            asset_id,
            inputs,
            outputs,
        })) = &block.payload
        {
            // (a) Les payloads coordinator-only ne passent PAS par
            //     `validate_output_conditions` dans le pipeline (BridgeMint,
            //     Seize, Reverse, Reward non plus). On l'appelle donc
            //     EXPLICITEMENT : un `MultiSig` malformé écrit dans l'UTXO set
            //     rendrait le change de la réserve définitivement indépensable.
            if let Err(e) = crate::validations::conditions::validate_output_conditions(outputs) {
                return Ok(PutResult::Rejected(format!("sponsor settle: {e}")));
            }

            let reserve = pms_types::sponsor_pool_address(asset_id);
            let mut in_sum = rust_decimal::Decimal::ZERO;
            for inp in inputs {
                match self.utxos.get(&inp.out).await {
                    // (b) Tous les inputs DOIVENT venir de la réserve de CET
                    //     asset. Sans ce garde, un règlement pourrait brûler la
                    //     réserve d'un autre émetteur — ou n'importe quel UTXO.
                    Some(o) if o.address == reserve && o.asset_id.is_none() => {
                        in_sum +=
                            rust_decimal::Decimal::from_str_exact(&o.amount).unwrap_or_default();
                    }
                    Some(_) => {
                        return Ok(PutResult::Rejected(format!(
                            "sponsor settle: input is not a native reserve UTXO of {asset_id}"
                        )));
                    }
                    None => {
                        return Ok(PutResult::Rejected("sponsor settle: unknown input".into()));
                    }
                }
            }

            // (c) Le change ne peut retourner QUE sur la réserve : un output
            //     ailleurs serait un détournement déguisé en règlement.
            let mut out_sum = rust_decimal::Decimal::ZERO;
            for out in outputs {
                if out.address != reserve || out.asset_id.is_some() {
                    return Ok(PutResult::Rejected(
                        "sponsor settle: change must return to the reserve".into(),
                    ));
                }
                out_sum += rust_decimal::Decimal::from_str_exact(&out.amount).unwrap_or_default();
            }

            // (d) Le brûlé DOIT être exactement la dette courante. Ni plus (on
            //     détruirait des dépôts non consommés), ni moins (la dette ne se
            //     refermerait jamais).
            let lock_arc = self
                .sponsor_pool_locks
                .entry(asset_id.clone())
                .or_insert_with(|| std::sync::Arc::new(tokio::sync::Mutex::new(())))
                .clone();
            sponsor_pool_guard = Some(lock_arc.lock_owned().await);
            let pool = match self.store.get_sponsor_pool(asset_id) {
                Ok(Some(p)) => p,
                Ok(None) => {
                    return Ok(PutResult::Rejected(format!(
                        "sponsor settle: no reserve for {asset_id}"
                    )));
                }
                Err(e) => {
                    return Ok(PutResult::Rejected(format!(
                        "sponsor settle pool read: {e}"
                    )));
                }
            };
            let burned = in_sum - out_sum;
            if burned != pool.settleable() {
                return Ok(PutResult::Rejected(format!(
                    "sponsor settle: burn {burned} != outstanding debt {} for {asset_id}",
                    pool.settleable()
                )));
            }
            sponsor_settle = Some((asset_id.clone(), burned));
        }
        // ─── SponsorWithdraw (protocole 2.9) : retrait signé par le créateur ───
        if let Some(PayloadEnvelope::Plain(PlainPayload::SponsorWithdraw {
            asset_id,
            inputs,
            outputs,
            to,
            amount,
            auth_pubkey_hex,
            auth_signature_b64,
        })) = &block.payload
        {
            // (a) Conditions de dépense des outputs — appel EXPLICITE : les
            //     payloads dépensant sans `unlocks` ne passent pas par ce
            //     contrôle dans le pipeline.
            if let Err(e) = crate::validations::conditions::validate_output_conditions(outputs) {
                return Ok(PutResult::Rejected(format!("sponsor withdraw: {e}")));
            }

            let meta = match self.resolve_asset_metadata_strict(asset_id) {
                Ok(Some(m)) => m,
                Ok(None) => {
                    return Ok(PutResult::Rejected(format!(
                        "sponsor withdraw: asset not found: {asset_id}"
                    )));
                }
                Err(e) => {
                    return Ok(PutResult::Rejected(format!("sponsor withdraw lookup: {e}")));
                }
            };

            let withdrawn = match rust_decimal::Decimal::from_str_exact(amount.trim()) {
                Ok(v) if v > rust_decimal::Decimal::ZERO => v,
                _ => {
                    return Ok(PutResult::Rejected(
                        "sponsor withdraw: amount must be a positive decimal".into(),
                    ));
                }
            };

            // (b) Lock AVANT la lecture du solde, tenu jusqu'à l'apply.
            let lock_arc = self
                .sponsor_pool_locks
                .entry(asset_id.clone())
                .or_insert_with(|| std::sync::Arc::new(tokio::sync::Mutex::new(())))
                .clone();
            sponsor_pool_guard = Some(lock_arc.lock_owned().await);
            let pool = match self.store.get_sponsor_pool(asset_id) {
                Ok(Some(p)) => p,
                Ok(None) => {
                    return Ok(PutResult::Rejected(format!(
                        "sponsor withdraw: no reserve for {asset_id}"
                    )));
                }
                Err(e) => {
                    return Ok(PutResult::Rejected(format!(
                        "sponsor withdraw pool read: {e}"
                    )));
                }
            };

            // (c) Signature du `creator` — PAS du `mint_authority` : c'est
            //     l'argent de celui qui a approvisionné la réserve, pas de celui
            //     qui a le droit d'émettre des unités. Liée à la version
            //     COURANTE du pool, au destinataire ET au montant : sans le
            //     destinataire un intermédiaire rejouerait vers sa propre
            //     adresse, sans le montant il viderait la réserve.
            let msg = pms_types::sponsor_withdraw_signing_message(
                &self.wire_meta.network_id,
                asset_id,
                amount,
                to,
                pool.version,
            );
            if crate::validations::signature::verify_detached_signature(
                msg.as_bytes(),
                auth_pubkey_hex,
                auth_signature_b64,
            )
            .is_err()
            {
                return Ok(PutResult::Rejected(
                    "sponsor withdraw: invalid authorization signature".into(),
                ));
            }
            if !crate::validations::ownership::unlock_matches_address(
                auth_pubkey_hex,
                &meta.creator,
            ) {
                return Ok(PutResult::Rejected(
                    "sponsor withdraw: signer is not the asset creator".into(),
                ));
            }

            // (d) L'INVARIANT ANTI-VOL. `withdrawable()` se calcule sur
            //     `consumed`, jamais sur `settled` : sinon le créateur pourrait
            //     retirer, dans la fenêtre entre deux règlements, du PMS que ses
            //     utilisateurs ont déjà dépensé — le réseau aurait rendu le
            //     service sans être payé. La franchise n'y entre jamais non plus.
            if withdrawn > pool.withdrawable() {
                return Ok(PutResult::Rejected(format!(
                    "sponsor withdraw: {withdrawn} exceeds withdrawable {} for {asset_id}",
                    pool.withdrawable()
                )));
            }

            // (e) Tous les inputs viennent de la réserve ; les outputs vont au
            //     destinataire déclaré (pour `amount`) ou reviennent à la
            //     réserve (change). Rien d'autre.
            let reserve = pms_types::sponsor_pool_address(asset_id);
            let mut in_sum = rust_decimal::Decimal::ZERO;
            for inp in inputs {
                match self.utxos.get(&inp.out).await {
                    Some(o) if o.address == reserve && o.asset_id.is_none() => {
                        in_sum +=
                            rust_decimal::Decimal::from_str_exact(&o.amount).unwrap_or_default();
                    }
                    Some(_) => {
                        return Ok(PutResult::Rejected(format!(
                            "sponsor withdraw: input is not a native reserve UTXO of {asset_id}"
                        )));
                    }
                    None => {
                        return Ok(PutResult::Rejected(
                            "sponsor withdraw: unknown input".into(),
                        ));
                    }
                }
            }
            let mut to_recipient = rust_decimal::Decimal::ZERO;
            let mut to_reserve = rust_decimal::Decimal::ZERO;
            for out in outputs {
                if out.asset_id.is_some() {
                    return Ok(PutResult::Rejected(
                        "sponsor withdraw: outputs must be native PMS".into(),
                    ));
                }
                let v = rust_decimal::Decimal::from_str_exact(&out.amount).unwrap_or_default();
                if out.address == reserve {
                    to_reserve += v;
                } else if out.address == *to {
                    to_recipient += v;
                } else {
                    return Ok(PutResult::Rejected(
                        "sponsor withdraw: output to neither the recipient nor the reserve".into(),
                    ));
                }
            }
            if to_recipient != withdrawn {
                return Ok(PutResult::Rejected(format!(
                    "sponsor withdraw: recipient receives {to_recipient}, declared {withdrawn}"
                )));
            }
            // Conservation stricte : un retrait ne brûle RIEN. Tout ce qui sort
            // de la réserve va au destinataire ou y revient.
            if in_sum != to_recipient + to_reserve {
                return Ok(PutResult::Rejected(format!(
                    "sponsor withdraw: inputs {in_sum} != outputs {}",
                    to_recipient + to_reserve
                )));
            }

            sponsor_withdraw = Some((asset_id.clone(), withdrawn));
        }
        // ─── MarketSettle (protocole 2.7) : règlement atomique + royalty enforced ───
        // Réutilise la MÊME validation UTXO que TxUtxo (signatures, ownership,
        // conservation par-asset, compliance) via `validate_plain_txutxo`, PUIS
        // impose le gate royalty/rôles (`validations::market`). La royalty est
        // RÉ-DÉRIVÉE du registre de `asset_sold` — impossible pour le builder de
        // sous-payer le créateur : un settlement non conforme est REJETÉ ici.
        if let Some(PayloadEnvelope::Plain(PlainPayload::MarketSettle {
            tx,
            asset_sold,
            quantity,
            price_asset,
            price,
            seller,
            buyer,
        })) = &block.payload
        {
            use crate::validations::market;
            // 0. Interrupteur `fungible_market` (0.35.0 A4, interdit par le profil
            // `closed_loop`) — éteint, un règlement ne vend qu'un ITEM (classe
            // SFT) : vendre un token fongible contre une autre monnaie ferait
            // apparaître un prix entre deux monnaies. Même règle que
            // `POST /v1/market/settle`. Fail-closed : config ou registre
            // illisible ⇒ refus. La config est lue une fois pour tout l'arm.
            let settle_cfg = match self.store.get_runtime_config() {
                Ok(cfg) => cfg,
                Err(e) => {
                    return Ok(PutResult::Rejected(format!(
                        "MarketSettle: runtime config unavailable: {e}"
                    )));
                }
            };
            if !settle_cfg.features.get(pms_config::Feature::FungibleMarket) {
                match self.store.get_sft_class(asset_sold) {
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        return Ok(PutResult::Rejected(format!(
                            "MarketSettle may only sell items (SFT classes) while fungible_market \
                             is off; '{asset_sold}' is a fungible asset"
                        )));
                    }
                    Err(e) => {
                        return Ok(PutResult::Rejected(format!(
                            "MarketSettle: asset lookup failed: {e}"
                        )));
                    }
                }
            }
            // 1. Validation UTXO complète (source unique partagée avec TxUtxo).
            //    Retourne les UTXOs dépensés résolus (adresse propriétaire + asset)
            //    nécessaires au binding de rôle vendeur/acheteur.
            let input_outputs = match self.validate_plain_txutxo(tx, policy, now_ms).await {
                Ok(outs) => outs,
                Err(e) => return Ok(PutResult::Rejected(format!("settlement tx: {}", e.detail))),
            };
            // 2. Montants déclarés.
            let Ok(qty) = rust_decimal::Decimal::from_str_exact(quantity) else {
                return Ok(PutResult::Rejected(
                    "settlement: quantity not a decimal".to_string(),
                ));
            };
            let Ok(price_dec) = rust_decimal::Decimal::from_str_exact(price) else {
                return Ok(PutResult::Rejected(
                    "settlement: price not a decimal".to_string(),
                ));
            };
            // 3. Politique royalty de l'ASSET VENDU (registre) + décimales du prix.
            //    Résolution FAIL-CLOSED (audit F5) : une erreur store rejette (pas
            //    de bypass royalty ni de fork consensus). Ok(None) = pas de
            //    politique → royalty 0 (swap atomique pur, toujours valide).
            let sold_meta = match self.resolve_asset_metadata_strict(asset_sold) {
                Ok(m) => m,
                Err(e) => return Ok(PutResult::Rejected(format!("settlement: {e}"))),
            };
            let (royalty, beneficiary) = match sold_meta.and_then(|m| m.effective_royalty()) {
                Some((bps, b)) => {
                    let price_meta = match price_asset.as_deref() {
                        Some(a) => match self.resolve_asset_metadata_strict(a) {
                            Ok(m) => m,
                            Err(e) => return Ok(PutResult::Rejected(format!("settlement: {e}"))),
                        },
                        None => None,
                    };
                    let dec = market::price_decimals(price_meta.map(|m| m.decimals));
                    // compute_royalty is fallible (overflow → None, audit F3).
                    match market::compute_royalty(price_dec, bps, dec) {
                        Some(r) => (r, Some(b)),
                        None => {
                            return Ok(PutResult::Rejected(
                                "settlement: royalty computation overflow".to_string(),
                            ));
                        }
                    }
                }
                None => (rust_decimal::Decimal::ZERO, None),
            };
            // 4. Gate forme + binding de rôle.
            let check = market::SettlementCheck {
                asset_sold,
                quantity: qty,
                price_asset: price_asset.as_deref(),
                price: price_dec,
                seller,
                buyer,
                royalty,
                beneficiary: beneficiary.as_deref(),
            };
            if let Err(e) = market::validate_settlement(&input_outputs, &tx.outputs, &check) {
                // `e` is already self-prefixed with "settlement:" — don't double it.
                tracing::warn!(
                    "🚫 MarketSettle rejected on block {}: {e}",
                    &wb.id[..16.min(wb.id.len())]
                );
                return Ok(PutResult::Rejected(e));
            }
            // 5. Gaz sponsorisé d'un règlement (protocole 2.9 P2f).
            //
            // Un règlement touche DEUX actifs custom, donc `resolve_sponsored_charge`
            // — qui exige un actif unique — abandonne. C'est précisément la
            // faille par laquelle le waiver du chemin marché avait survécu à
            // 2.9 : quand l'acheteur n'avait pas de PMS, le frais était annulé.
            //
            // Le verdict n'est PAS lu du payload : il est RE-DÉRIVÉ ici avec la
            // même fonction que le serveur, depuis le registre. Un serveur
            // menteur ne peut donc pas désigner une réserve qui n'aurait pas dû
            // payer, ni en faire payer une plus qu'elle ne doit.
            if let Some(price_a) = price_asset.as_deref() {
                use rust_decimal::Decimal;
                let rc = &settle_cfg;
                let floor = Decimal::from_str_exact(&rc.base_fee).unwrap_or_default();
                let ratio = Decimal::from(rc.fee_rate_bps) / Decimal::from(10_000);
                // FAIL-CLOSED, comme la royalty du même arm (audit F5) : une
                // erreur transitoire de store ne doit PAS se lire « pas de
                // politique », ce qui ramènerait le frais attendu au simple
                // plancher et laisserait passer un règlement sous-facturé.
                let price_pol = match self.store.resolve_asset_policy(price_a) {
                    Ok(p) => p,
                    Err(e) => {
                        return Ok(PutResult::Rejected(format!(
                            "settlement: sponsored gas policy lookup: {e}"
                        )));
                    }
                };

                // Frais attendu, sur l'assiette du PRIX. Multiplicateur de
                // congestion à 1, comme sur le chemin de validation ordinaire :
                // la validation est un plancher, pas une re-cotation.
                let expected = match price_pol.as_deref() {
                    Some(pol) => {
                        pms_economics::sponsored_gas::quote_sponsored_gas(
                            pol,
                            price_dec,
                            floor,
                            ratio,
                            Decimal::ONE,
                            false,
                        )
                        .fee
                    }
                    None => floor,
                };

                // Ce que l'acheteur a réellement brûlé (in − out en natif).
                let burned = native_total(&input_outputs) - native_total(&tx.outputs);

                if burned < expected {
                    let sold_pol = match self.store.resolve_asset_policy(asset_sold) {
                        Ok(p) => p,
                        Err(e) => {
                            return Ok(PutResult::Rejected(format!(
                                "settlement: sponsored gas policy lookup: {e}"
                            )));
                        }
                    };
                    // L'allowlist s'oppose à l'ACHETEUR, comme sur le chemin de
                    // transfert ordinaire : c'est lui qui consomme le service.
                    // Sans ce contrôle, un émetteur ayant restreint sa réserve
                    // verrait n'importe quel acheteur la vider via le marché.
                    // Fail-closed : une erreur de lecture vaut « non inscrit ».
                    use pms_economics::sponsored_gas::MarketSponsorCandidate;
                    let buyer_id = crate::validations::ownership::address_identity(buyer);
                    let side = pms_economics::sponsored_gas::arbitrate_market_sponsor(
                        MarketSponsorCandidate {
                            policy: price_pol.as_deref(),
                            base: price_dec,
                            buyer_allowed: self
                                .store
                                .is_sponsor_allowed(price_a, &buyer_id)
                                .unwrap_or(false),
                        },
                        MarketSponsorCandidate {
                            policy: sold_pol.as_deref(),
                            base: qty,
                            buyer_allowed: self
                                .store
                                .is_sponsor_allowed(asset_sold, &buyer_id)
                                .unwrap_or(false),
                        },
                        expected,
                    );
                    let Some(side) = side else {
                        // Ni l'acheteur ni une réserve ne paient : REFUS. C'est
                        // le waiver supprimé — une vente gratuite n'existe plus.
                        return Ok(PutResult::Rejected(format!(
                            "settlement: insufficient fees and no eligible sponsor reserve \
                             (asset_sold={asset_sold}, price_asset={price_a})"
                        )));
                    };
                    let payer_asset = match side {
                        pms_economics::sponsored_gas::SponsorSide::Price => price_a.to_string(),
                        pms_economics::sponsored_gas::SponsorSide::Sold => asset_sold.clone(),
                    };
                    // Même verrou et même pré-contrôle que le chemin TxUtxo —
                    // sans eux deux règlements concurrents dépenseraient le
                    // même solde.
                    match self
                        .lock_and_precheck_sponsor_pool(&payer_asset, expected, now_ms as i64)
                        .await
                    {
                        Ok(guard) => sponsor_pool_guard = Some(guard),
                        Err(reason) => return Ok(PutResult::Rejected(reason)),
                    }
                    // Le quota par adresse décompte l'ACHETEUR : c'est lui qui
                    // consomme le service, pas le vendeur ni le bénéficiaire.
                    sponsor_charge = Some(pms_types_economics::SponsorCharge {
                        asset_id: payer_asset,
                        fee: expected,
                        spender: crate::validations::ownership::address_identity(buyer),
                    });
                }
            }

            tracing::info!(
                "🛒 MarketSettle OK: buyer={} qty={} of {} price={} {} (royalty {} → {}) block={}",
                &buyer[..20.min(buyer.len())],
                quantity,
                asset_sold,
                price,
                price_asset.as_deref().unwrap_or("PMS"),
                royalty,
                beneficiary.as_deref().unwrap_or("-"),
                &wb.id[..16.min(wb.id.len())],
            );
        }
        if let Some(PayloadEnvelope::Plain(PlainPayload::BridgeLock {
            inputs,
            amount,
            asset_id,
            dest_ledger_id,
            change,
            ..
        })) = &block.payload
        {
            // 0.35.0 A4 — le bridge ne relie que des ledgers INTERNES de ce
            // moteur : la destination doit être un autre ledger enregistré. Sans
            // registre câblé, rien ne prouve qu'elle existe ⇒ refus (des fonds
            // verrouillés vers nulle part seraient détruits). Contrôle synchrone,
            // fait avant la lecture des inputs.
            let internal = self
                .bridge_resolver
                .read()
                .as_ref()
                .is_some_and(|(r, me)| r.is_internal_bridge_destination(me, dest_ledger_id));
            if !internal {
                return Ok(PutResult::Rejected(format!(
                    "bridge lock: destination '{dest_ledger_id}' is not another registered internal ledger"
                )));
            }
            let spent = match crate::validations::transactions::fetch_spent_outputs(
                &self.utxos,
                inputs,
            )
            .await
            {
                Ok(s) => s,
                Err(e) => {
                    return Ok(PutResult::Rejected(format!(
                        "bridge lock utxo validation failed: {e}"
                    )));
                }
            };
            // Strict sous `closed_loop` (illisible ⇒ oui) ou dès qu'il y a un
            // rendu : un bloc antérieur sans rendu se rejoue sous la règle d'avant.
            let strict = !change.is_empty()
                || pms_interface::NetDagAdapter::closed_loop_status(self).unwrap_or(true);
            if let Err(e) = crate::validations::transactions::validate_bridge_lock(
                &spent,
                amount,
                asset_id,
                change,
                &self.demurrage_rates(&spent),
                now_ms,
                strict,
            ) {
                return Ok(PutResult::Rejected(format!(
                    "bridge lock utxo validation failed: {e}"
                )));
            }
            if let Some(party) = self.frozen_party_among(&spent) {
                return Ok(PutResult::Rejected(format!(
                    "compliance: sender address is frozen: {party}"
                )));
            }
        }

        // BridgeMint anti-replay (audit rang 3, B3) — EARLY reject (optimization).
        // A BridgeMint creates funds backed by a source-ledger BridgeLock; each
        // lock may be minted AT MOST ONCE. A replayed/re-signed BridgeMint reusing
        // an already-minted `lock_block_id` would re-mint out of nothing
        // (inflation). This skips the expensive UTXO validation below for a replay
        // we can already see: the `bridge_consumed` CF (authoritative across
        // restarts) OR the in-flight RAM claim. The AUTHORITATIVE guard is the
        // atomic `try_consume_bridge_lock` at the commit point (just before
        // `apply_diff`, mirroring the double-spend guard) — this is purely an
        // early-out.
        if let Some(PayloadEnvelope::Plain(PlainPayload::BridgeMint { lock_block_id, .. })) =
            &block.payload
        {
            let durably_consumed = match self.store.is_bridge_lock_consumed(lock_block_id).await {
                Ok(c) => c,
                Err(e) => {
                    return Ok(PutResult::Rejected(format!(
                        "bridge_consumed lookup failed: {e}"
                    )));
                }
            };
            if durably_consumed || self.dag.is_bridge_lock_consumed_ram(lock_block_id) {
                return Ok(bridge_replay_rejected(lock_block_id));
            }
        }

        // BridgeMint cross-ledger reconciliation (audit rang 3, B3). The mint must
        // EXACTLY back a real source `BridgeLock`: same total amount, same asset,
        // same recipient. Without this a coordinator BUG (or key compromise) could
        // mint MORE than was locked (inflation) or to the WRONG recipient (theft).
        // This (destination) adapter's store is prefix-scoped and can't read the
        // source ledger, so it delegates to the injected cross-ledger
        // `BridgeLockResolver` (the LedgerManager). FAIL-CLOSED: a BridgeMint with
        // no resolver wired, or referencing a non-existent lock, is rejected.
        if let Some(PayloadEnvelope::Plain(PlainPayload::BridgeMint {
            outputs,
            lock_block_id,
            source_ledger_id,
            ..
        })) = &block.payload
        {
            // Clone the (resolver, ledger_id) pair and drop the lock guard BEFORE
            // awaiting the resolver (parking_lot guards are not Send and must not
            // be held across .await).
            let wired = self.bridge_resolver.read().clone();
            let Some((resolver, my_ledger_id)) = wired else {
                return Ok(PutResult::Rejected(
                    "bridge mint reconciliation unavailable: no resolver wired".to_string(),
                ));
            };
            let lock = match resolver
                .resolve_bridge_lock(source_ledger_id, lock_block_id)
                .await
            {
                Ok(Some(l)) => l,
                Ok(None) => {
                    return Ok(PutResult::Rejected(format!(
                        "bridge mint references unknown lock {lock_block_id} on source ledger {source_ledger_id}"
                    )));
                }
                Err(e) => {
                    return Ok(PutResult::Rejected(format!(
                        "bridge lock resolution failed: {e}"
                    )));
                }
            };
            if let Err(e) = reconcile_bridge_mint(outputs, &lock, &my_ledger_id) {
                return Ok(PutResult::Rejected(e));
            }
        }


        // TokenBurn (plan §3.1, voie B) : validation complète owner-signée +
        // conservation-burn (inputs = change + amount détruit). Hot path, comme
        // TxUtxo/BridgeLock.
        if let Some(PayloadEnvelope::Plain(PlainPayload::TokenBurn {
            tx,
            asset_id,
            amount,
            owner,
        })) = &block.payload
        {
            use crate::validations::transactions::validate_token_burn_async;
            let burn_input_outputs = match validate_token_burn_async(
                &self.utxos,
                tx,
                asset_id,
                amount,
                owner,
                policy,
                now_ms,
            )
            .await
            {
                Ok(outs) => outs,
                Err(e) => {
                    return Ok(PutResult::Rejected(format!(
                        "token burn validation failed: {e}"
                    )));
                }
            };
            // Compliance : le burner (et donc le change, qui lui revient) ne
            // doit pas être gelé, ni aucune clé qui signe le burn (0.40.0).
            if let Some(party) = self.frozen_party_among(&burn_input_outputs) {
                return Ok(PutResult::Rejected(format!(
                    "compliance: burner address is frozen: {party}"
                )));
            }
            if let Some(pk) = self.frozen_signer_of(&tx.unlocks) {
                return Ok(PutResult::Rejected(format!(
                    "compliance: signing key is frozen: {pk}"
                )));
            }
        }

        let t_utxo_val = t_utxo_val_start.elapsed();

        // 4.b) DAG validation is handled by the lock-free pipeline:
        //   - Parent existence: checked in step 4.a (RAM DAG + store)
        //   - Double-spend / UTXO: checked in step 4.new (ShardedUtxoSet)
        //   - Structural checks: steps 2.d, 2.e, 2.f above
        // The legacy locked validate_block() was removed as it caused 27-280ms latency.
        let t_dag_val_start = std::time::Instant::now();
        let t_dag_val = t_dag_val_start.elapsed();

        // ============================================================
        // 5) PERSISTENCE ATOMIQUE EN ROCKSDB
        // ============================================================
        //
        // On convertit le WireBlock en StoredBlock (format de stockage), et on
        // utilise append_block_atomic() pour garantir:
        //   - idempotence (AlreadyExists si bloc deja present),
        //   - mise a jour coherente des index (tips, children_count, timestamps).
        let sb = StoredBlock {
            id: wb.id.clone(),
            parents: wb.parents.clone(),
            payload_json: wb.payload_json.clone(), // deferred clone -- rejected blocks skip this
            nonce: wb.nonce,
            network_id: wb.network_id.clone(),
            protocol_version: wb.protocol_version,
            signer_pk_hex: wb.signer_pk_hex.clone(),
            signature_hex: wb.signature_hex.clone(),
            metadata: wb.metadata.clone(),
        };

        // UTXO delta: callers of `persist_block_with_delta` supply the
        // plaintext view of an encrypted transaction here. If present, it
        // takes precedence over any delta the pipeline could have derived
        // from the payload — and it MUST, because for encrypted payloads
        // the pipeline can't see the plaintext at all (`_ => None` branch
        // below). Applying the caller's delta inside the same critical
        // section as the block insert closes the H1 race.
        // Demurrage 2.5 : chaque UTXO créé est estampillé `created_at` par le
        // SYSTÈME (même horloge `now_ms` que la validation) — toute valeur
        // client est écrasée (anti-antidatage). Base du calcul de décote.
        let stamp = |out: &pms_types::TxOutput| -> pms_types::TxOutput {
            pms_types::TxOutput {
                created_at: Some(now_ms),
                ..out.clone()
            }
        };
        // Forme canonique des `create` du delta : un seul endroit construit
        // les tuples (block_id, index, output estampillé) — un futur payload
        // à UTXO ne peut pas oublier le stamp.
        let stamped_creates =
            |outs: &[pms_types::TxOutput]| -> Vec<(String, u32, pms_types::TxOutput)> {
                outs.iter()
                    .enumerate()
                    .map(|(i, out)| (sb.id.clone(), i as u32, stamp(out)))
                    .collect()
            };

        let delta = if let Some(d) = external_delta {
            Some(d)
        } else {
            match &payload {
            Some(PayloadEnvelope::Plain(PlainPayload::Mint { outputs, .. }))
            | Some(PayloadEnvelope::Plain(PlainPayload::CustodialMint { outputs, .. }))
            | Some(PayloadEnvelope::Plain(PlainPayload::GameSettle { outputs, .. })) => {
                // Mint / CustodialMint / GameSettle = create only (no inputs). All stamp
                // `created_at` via the system clock (anti-antidatage).
                Some(UtxoDelta {
                    spend: vec![],
                    create: stamped_creates(outputs),
                })
            }

            // Versement des récompenses (0.40.0 B3d) : création seule, comme
            // Mint ; un output par ligne, dans l'ordre des lignes.
            Some(PayloadEnvelope::Plain(PlainPayload::HolderRewardPayout { lines, .. })) => {
                Some(UtxoDelta {
                    spend: vec![],
                    create: stamped_creates(&pms_types::HolderRewardPayoutLine::outputs(lines)),
                })
            }

            // MarketSettle partage EXACTEMENT la mécanique UTXO de TxUtxo (dépense
            // les inputs, crée les outputs item/royalty/net/change, brûle le gas
            // `tx.fee` → part treasury). Même arme = zéro divergence de delta.
            Some(PayloadEnvelope::Plain(PlainPayload::TxUtxo(tx)))
            | Some(PayloadEnvelope::Plain(PlainPayload::MarketSettle { tx, .. }))
            // Un dépôt est une transaction PMS native comme une autre : elle
            // dépense des UTXOs, en crée (la réserve + le change), et brûle son
            // frais. Aucune raison de l'exonérer — le déposant détient du PMS
            // par définition.
            | Some(PayloadEnvelope::Plain(PlainPayload::SponsorDeposit { tx, .. })) => {
                // Tx = spend inputs + create outputs
                let spend = tx
                    .inputs
                    .iter()
                    .map(|inp| (inp.out.txid.clone(), inp.out.index))
                    .collect();

                let create = stamped_creates(&tx.outputs);

                // Accumulation du pool de fees pour le Treasury
                // Calcul: fee * (treasury_fee_bps / 10000)
                if let Ok(runtime_config) = self.store.get_runtime_config() {
                    if runtime_config.treasury_fee_bps > 0 {
                        // Parse fee (format decimal: "1.50000000")
                        if let Ok(fee_decimal) = rust_decimal::Decimal::from_str_exact(&tx.fee) {
                            // Convertir en satoshis (8 decimales) with overflow protection
                            let fee_sats = match (fee_decimal
                                * rust_decimal::Decimal::from(100_000_000))
                            .to_u64()
                            {
                                Some(v) => v,
                                None => {
                                    tracing::error!(
                                        "Fee overflow: {} exceeds u64 range, capping",
                                        fee_decimal
                                    );
                                    u64::MAX
                                }
                            };

                            // Part pour le Treasury (use u128 intermediate to prevent overflow)
                            let treasury_portion = ((fee_sats as u128)
                                * u128::from(runtime_config.treasury_fee_bps)
                                / 10000) as u64;

                            if treasury_portion > 0 {
                                if let Err(e) = self.store.add_to_fee_pool(treasury_portion) {
                                    tracing::warn!("Failed to add to fee pool: {}", e);
                                }
                            }
                        }
                    }
                }

                Some(UtxoDelta { spend, create })
            }

            Some(PayloadEnvelope::Plain(PlainPayload::TokenBurn { tx, .. })) => {
                // TokenBurn (plan §3.1, voie B) = spend inputs + create CHANGE
                // outputs. La part brûlée (inputs − change) ne crée aucun output
                // → la supply baisse. Pas d'accumulation de fee (un burn ne paie
                // pas de frais — garanti par validate_token_burn_async).
                let spend = tx
                    .inputs
                    .iter()
                    .map(|inp| (inp.out.txid.clone(), inp.out.index))
                    .collect();
                let create = stamped_creates(&tx.outputs);
                Some(UtxoDelta { spend, create })
            }

            Some(PayloadEnvelope::Plain(PlainPayload::Reward {
                fee_outputs,
                reward_outputs,
                ..
            })) => {
                // Reward = create outputs for fee distribution + block rewards (no inputs)
                // fee_outputs: treasury, creator, parent signers
                // reward_outputs: creator, treasury
                // fee_outputs puis reward_outputs — l'ordre fixe l'index des
                // OutputId (cf. PlainPayload::outputs()). Toujours PMS natif :
                // asset_id forcé à None.
                let create: Vec<(String, u32, pms_types::TxOutput)> = fee_outputs
                    .iter()
                    .chain(reward_outputs.iter())
                    .enumerate()
                    .map(|(i, out)| {
                        (
                            sb.id.clone(),
                            i as u32,
                            pms_types::TxOutput {
                                asset_id: None,
                                ..stamp(out)
                            },
                        )
                    })
                    .collect();

                if create.is_empty() {
                    None
                } else {
                    Some(UtxoDelta {
                        spend: vec![],
                        create,
                    })
                }
            }

            // SponsorSettle : dépense les UTXOs de la réserve, recrée le change.
            // La différence est brûlée — même forme qu'un frais natif.
            Some(PayloadEnvelope::Plain(PlainPayload::SponsorSettle { inputs, outputs, .. }))
            | Some(PayloadEnvelope::Plain(PlainPayload::SponsorWithdraw { inputs, outputs, .. })) => {
                let spend = inputs
                    .iter()
                    .map(|inp| (inp.out.txid.clone(), inp.out.index))
                    .collect();
                Some(UtxoDelta { spend, create: stamped_creates(outputs) })
            }
            Some(PayloadEnvelope::Plain(PlainPayload::BridgeLock { inputs, change, .. })) => {
                // BridgeLock = spend inputs ; `amount` leaves this ledger, the
                // change (0.35.0 A8) comes back to the sender here.
                let spend = inputs
                    .iter()
                    .map(|inp| (inp.out.txid.clone(), inp.out.index))
                    .collect();
                Some(UtxoDelta {
                    spend,
                    create: stamped_creates(change),
                })
            }

            Some(PayloadEnvelope::Plain(PlainPayload::BridgeMint { outputs, .. })) => {
                // BridgeMint = create outputs, spend nothing (funds arrive on this ledger)
                Some(UtxoDelta {
                    spend: vec![],
                    create: stamped_creates(outputs),
                })
            }

            // Compliance: Seize and Reverse have UTXO deltas (spend + create)
            Some(PayloadEnvelope::Plain(PlainPayload::Seize {
                inputs, outputs, ..
            })) => {
                let spend = inputs
                    .iter()
                    .map(|inp| (inp.out.txid.clone(), inp.out.index))
                    .collect();
                Some(UtxoDelta {
                    spend,
                    create: stamped_creates(outputs),
                })
            }
            Some(PayloadEnvelope::Plain(PlainPayload::Reverse {
                inputs, outputs, ..
            })) => {
                let spend = inputs
                    .iter()
                    .map(|inp| (inp.out.txid.clone(), inp.out.index))
                    .collect();
                Some(UtxoDelta {
                    spend,
                    create: stamped_creates(outputs),
                })
            }
                // Freeze/Unfreeze: no UTXO changes (registry-only)
                _ => None,
            }
        };

        // Note: append_block_atomic_with_utxo prend Option<&UtxoDelta>
        // === ASYNC PERSISTENCE: Update RAM first, persist in background ===

        // IDEMPOTENCE (audit S4) — déduplication AVANT toute mutation d'état.
        // Un bloc déjà présent dans le DAG (re-gossip réseau, retry client,
        // replay malveillant) ne DOIT PAS ré-appliquer son `UtxoDelta` : sinon
        // la supply double / les UTXOs sont re-crédités à chaque re-soumission
        // (inflation, classe du bug double-apply v0.7.20). Ce check DOIT
        // précéder `apply_diff` ci-dessous. Le placer après (ancien ordre)
        // appliquait le delta en RAM PUIS renvoyait AlreadyExists — masquant la
        // double-application et faisant diverger RAM/disk (le persist disque,
        // lui, est gated par ce même early-return, donc jamais ré-écrit).
        if self.dag.contains_block(&sb.id) {
            return Ok(PutResult::AlreadyExists);
        }

        // ── Limites de transfert (0.35.0 A6) — vérification ─────────────
        // AVANT toute consommation irréversible (anti-rejeu bridge et
        // custodial, plafond natif du bridge, claims des inputs) : un refus ici
        // ne laisse rien à défaire. Le plan tient le verrou du jour (lecture) et
        // ceux des identités imputées ; relâché après `apply_diff`.
        let mut limit_plan: Option<crate::transfer_limits::LimitPlan> = None;
        if let Some(d) = &delta {
            match self
                .check_transfer_limits(&payload, delta_is_external, d, policy)
                .await
            {
                Ok(plan) => limit_plan = Some(plan),
                Err(reason) => {
                    tracing::info!(
                        target = "pms_limits",
                        block = %&sb.id[..16.min(sb.id.len())],
                        "{reason}"
                    );
                    if reason.starts_with(crate::transfer_limits::TRANSFER_LIMIT_REJECTION) {
                        crate::metrics::TRANSFER_LIMIT_REJECTIONS.inc();
                    }
                    return Ok(PutResult::Rejected(reason));
                }
            }
        }

        // ── Bridge-mint anti-replay CLAIM (atomic, in-process commit point) ──
        // The durable early reject above (validation section) catches replays of
        // already-persisted locks; THIS atomic claim is the authoritative commit
        // point that closes the validate→apply window for two concurrent mints
        // of the SAME source lock racing before either's durable write lands.
        // `try_consume_bridge_lock` is an atomic DashSet test-and-set: exactly
        // one wins, the rest are rejected here (mirrors the double-spend guard).
        // (audit rang 3, B3)
        if let Some(PayloadEnvelope::Plain(PlainPayload::BridgeMint { lock_block_id, .. })) =
            &payload
        {
            if !self.dag.try_consume_bridge_lock(lock_block_id) {
                return Ok(bridge_replay_rejected(lock_block_id));
            }
        }

        // 0.35.0 A3 — APRÈS la claim anti-replay du bridge : un `BridgeMint`
        // rejoué en parallèle ne peut pas relever le plafond deux fois (un
        // `BridgeLock` refusé plus loin pour double-dépense n'aura fait que le
        // baisser — erreur conservatrice). Sous `closed_loop`, le PMS natif qui quitte ce ledger
        // (`BridgeLock`) ou y revient (`BridgeMint`) déplace le plafond de supply
        // avec la supply : sans cela, un aller-retour par le bridge ouvrirait de
        // la place qu'un recyclage pourrait remplir, puis bloquerait l'émission au
        // retour. Sous le même verrou que les mints natifs.
        let bridge_native_delta: Option<rust_decimal::Decimal> = match &payload {
            Some(PayloadEnvelope::Plain(PlainPayload::BridgeLock {
                amount,
                asset_id: None,
                ..
            })) => match rust_decimal::Decimal::from_str_exact(amount.trim()) {
                Ok(v) => Some(-v),
                Err(_) => return Ok(PutResult::Rejected(format!("bridge lock amount: {amount}"))),
            },
            Some(PayloadEnvelope::Plain(PlainPayload::BridgeMint { outputs, .. })) => {
                let mut total = rust_decimal::Decimal::ZERO;
                for o in outputs.iter().filter(|o| o.asset_id.is_none()) {
                    match rust_decimal::Decimal::from_str_exact(o.amount.trim()) {
                        Ok(v) => total += v,
                        Err(_) => {
                            return Ok(PutResult::Rejected(format!("bridge mint amount: {}", o.amount)));
                        }
                    }
                }
                (!total.is_zero()).then_some(total)
            }
            _ => None,
        };
        if let Some(delta) = bridge_native_delta {
            native_mint_guard = Some(self.native_mint_lock().lock_owned().await);
            if let Err(reason) = self.note_native_bridge_move(delta).await {
                // Rejet APRÈS la claim anti-rejeu d'un `BridgeMint` : la rendre,
                // sinon toute relance du même lock serait refusée comme rejeu
                // jusqu'au redémarrage alors qu'aucun mint n'existe.
                if let Some(PayloadEnvelope::Plain(PlainPayload::BridgeMint {
                    lock_block_id, ..
                })) = &payload
                {
                    self.dag.unconsume_bridge_lock(lock_block_id);
                }
                return Ok(PutResult::Rejected(reason));
            }
        }

        // ── Custodial-mint anti-replay CLAIM (atomic, in-process commit point) ──
        // Mirrors the bridge claim (protocole 2.8). The durable early reject
        // (validation section) catches replays of already-persisted nonces; THIS
        // atomic test-and-set closes the validate→apply window for two concurrent
        // mints of the SAME `(asset_id, mint_nonce)` racing before either's durable
        // write lands. Held under `asset_supply_guard` (per-asset) so ordering
        // vs the cap read is total. `CustodialMint` has no `spend`, so there is no
        // post-claim reject path before `apply_diff` → no unconsume needed here.
        if let Some(PayloadEnvelope::Plain(PlainPayload::CustodialMint {
            asset_id,
            mint_nonce,
            ..
        })) = &payload
        {
            let key = pms_types::custodial_mint_consumed_key(asset_id, mint_nonce);
            if !self.dag.try_consume_custodial_mint(&key) {
                return Ok(PutResult::Rejected(format!(
                    "custodial mint nonce already consumed (replay): {asset_id}"
                )));
            }
        }

        // ── Approbation de l'autorité froide (0.37.0 B4e) — consommée au
        // commit-point : une copie concurrente portant le même `request_id`
        // perd ici. L'écriture permanente part dans le batch du bloc.
        let mut authority_request_write: Option<pms_storage::AuthorityRequestWrite> = None;
        if let Some(id) = authority_request.take() {
            if !self.authority_requests.lock().insert(id.clone()) {
                return Ok(PutResult::Rejected(
                    crate::validations::cold_authority::already_used(&id, None),
                ));
            }
            authority_request_write = Some(pms_storage::AuthorityRequestWrite {
                key: pms_storage::authority_request_key(&id),
                block_id: wb.id.clone(),
            });
        }

        // ── Lot de gains de jeu (0.36.0 B1) — claim atomique au commit-point,
        // sous le verrou de l'actif. Aucun `spend` : rien à défaire après.
        // Le verrou d'émission de l'actif passe dans `asset_supply_guard`, tenu
        // jusqu'après `apply_diff` comme celui d'un mint custodial.
        if let Some(plan) = game_plan.take() {
            match self.commit_game_settle(plan, &wb.id) {
                Ok((writes, guard)) => {
                    game_settlement_writes = Some(writes);
                    asset_supply_guard = Some(guard);
                }
                Err(reason) => return Ok(PutResult::Rejected(reason)),
            }
        }

        // ── Versement des récompenses (0.40.0 B3d) — dus réglés atomiquement
        // au commit-point (un rejeu ou un versement concurrent perd ici) ; le
        // verrou d'émission d'un actif custom est tenu jusqu'après `apply_diff`.
        if let Some(plan) = holder_reward_payout_plan.take() {
            match self.commit_holder_reward_payout(plan, &mut holder_reward_writes) {
                // Un bloc n'a qu'un payload : aucun autre verrou d'émission n'est pris.
                Ok(guard) => asset_supply_guard = guard,
                Err(reason) => return Ok(PutResult::Rejected(reason)),
            }
        }


        let t0 = std::time::Instant::now();

        // 5.a) UTXO RAM Update FIRST (essential for preventing double-spend)
        //
        // Uses apply_diff() which groups operations by shard for minimal lock
        // acquisitions instead of sequential per-UTXO awaits.
        if let Some(d) = &delta {
            // ── Double-spend guard (atomic, lock-free) ──────────────────────
            // Claim every spent outpoint in the authoritative spent-set BEFORE
            // applying the UTXO delta. `try_mark_spent` is an atomic DashSet
            // test-and-set: when two concurrent blocks race on the same input,
            // the first claims it, the rest get `false` and are rejected here.
            // This is the commit point that closes the validate→apply TOCTOU —
            // validation reads the UTXO set lock-free and is only an early
            // reject; THIS is authoritative. Covers BOTH the plain hot-path and
            // the encrypted `external_delta` path. On a multi-input block that
            // conflicts mid-way, roll back the claims already made so
            // legitimately-unspent inputs are not locked up.
            let mut claimed: Vec<(&str, u32)> = Vec::with_capacity(d.spend.len());
            for (txid, idx) in &d.spend {
                if self.dag.try_mark_spent(txid, *idx) {
                    claimed.push((txid.as_str(), *idx));
                } else {
                    for (t, i) in &claimed {
                        self.dag.unmark_spent(t, *i);
                    }
                    tracing::warn!(
                        "🚫 double-spend rejected on block {}: outpoint {}:{} already spent",
                        &sb.id[..16.min(sb.id.len())],
                        txid,
                        idx
                    );
                    return Ok(PutResult::Rejected(format!(
                        "{DOUBLE_SPEND_REJECTION} outpoint {txid}:{idx} already spent"
                    )));
                }
            }

            let spends: Vec<pms_types::OutputId> = d
                .spend
                .iter()
                .map(|(txid, idx)| pms_types::OutputId {
                    txid: txid.clone(),
                    index: *idx,
                })
                .collect();
            let creates: Vec<(pms_types::OutputId, pms_types::TxOutput)> = d
                .create
                .iter()
                .map(|(txid, idx, out)| {
                    (
                        pms_types::OutputId {
                            txid: txid.clone(),
                            index: *idx,
                        },
                        out.clone(),
                    )
                })
                .collect();
            // ── Crédit du pool de sponsorisation (protocole 2.9) ──────────
            // Placé ICI, et pas dans l'arm de validation, pour une raison
            // précise : le SEUL rollback vivant du pipeline est `unmark_spent`
            // ci-dessus, qui défait les claims partiels quand un input est déjà
            // dépensé. Un `SponsorDeposit` A des `spend`, donc créditer avant
            // cette boucle ferait FUIR le crédit sur un rejet de double-spend —
            // du PMS apparaîtrait dans un pool pour un bloc qui n'existe pas.
            //
            // Lu et écrit sous `sponsor_pool_guard`, pris dans l'arm de
            // validation et relâché après `apply_diff`.
            if let Some((asset_id, credited)) = &sponsor_deposit {
                let mut pool = match self.store.get_sponsor_pool(asset_id) {
                    Ok(Some(p)) => p,
                    // Premier dépôt d'un asset créé avant 2.9, ou dont la
                    // franchise était désactivée : le pool naît vide.
                    Ok(None) => {
                        pms_types_economics::SponsorPool::new(asset_id.clone(), now_ms as i64)
                    }
                    Err(e) => {
                        return Ok(PutResult::Rejected(format!(
                            "sponsor deposit pool read: {e}"
                        )));
                    }
                };
                pool.deposited += *credited;
                tracing::info!(
                    "⛽ Sponsor pool credited: {} +{} → déposé={} disponible={} (block {})",
                    asset_id,
                    credited,
                    pool.deposited,
                    pool.available(),
                    wb.id
                );
                // Valeur ABSOLUE portée jusqu'au WriteBatch du bloc : un delta y
                // serait écrasé si deux dépôts du même asset tombaient dans le
                // même lot (cf. `BlockWrite`).
                sponsor_pool_updates.push(pool);
            }

            // ── Débit de la réserve pour une transaction sponsorisée (2.9) ─
            // Même emplacement et même raison que le crédit de dépôt ci-dessus :
            // APRÈS la boucle de claim des inputs, sinon un rejet de
            // double-spend laisserait la réserve débitée pour un bloc qui
            // n'existe pas. La disponibilité a été vérifiée dans l'arm de
            // validation, sous le MÊME `sponsor_pool_guard` toujours tenu ici —
            // aucune transaction concurrente n'a pu vider la réserve entre-temps.
            if let Some(pms_types_economics::SponsorCharge {
                asset_id,
                fee,
                spender,
            }) = &sponsor_charge
            {
                // Politique lue UNE fois : le quota par adresse et le plafond
                // journalier en sortent tous les deux, et deux lectures du même
                // registre dans le chemin de commit ne rachèteraient rien.
                let policy = self.store.resolve_asset_policy(asset_id).ok().flatten();
                let per_address = policy.as_ref().and_then(|p| p.per_address_daily_tx);
                // Le quota est VÉRIFIÉ ici mais CONSOMMÉ plus bas, après que le
                // débit de la réserve a réussi. Consommer d'abord ferait qu'une
                // réserve vide grignoterait le quota journalier des utilisateurs
                // honnêtes : le bloc est rejeté, mais leur unité serait partie.
                // Une unité de quota ne doit être dépensée que par une
                // transaction qui s'écrit réellement.
                if self
                    .sponsor_quota
                    .would_exceed(asset_id, spender, per_address, now_ms)
                {
                    crate::metrics::SPONSOR_REFUSALS
                        .with_label_values(&[asset_id.as_str(), "per_address_quota"])
                        .inc();
                    tracing::info!(
                        "⛽ Sponsored gas refused for {asset_id}: quota par adresse atteint"
                    );
                    return Ok(PutResult::Rejected(format!(
                        "sponsor charge refused for {asset_id}: per-address daily quota reached"
                    )));
                }

                let mut pool = match self.store.get_sponsor_pool(asset_id) {
                    Ok(Some(p)) => p,
                    Ok(None) => {
                        return Ok(PutResult::Rejected(format!(
                            "sponsored gas: reserve vanished for {asset_id}"
                        )));
                    }
                    Err(e) => {
                        return Ok(PutResult::Rejected(format!("sponsored gas pool read: {e}")));
                    }
                };
                // `try_charge` fait respecter le PLAFOND JOURNALIER en plus de
                // la disponibilité. Sans lui, un attaquant détenant une seule
                // unité du token viderait la réserve de son émetteur : le
                // plafond ne l'empêche pas de nuire, il borne la perte à une
                // journée de budget. Un refus ne mute rien.
                let cap = policy.as_ref().and_then(|p| p.daily_cap_pms);
                if let Err(e) = pool.try_charge(*fee, now_ms as i64, cap) {
                    let reason = match e {
                        pms_types_economics::SponsorChargeError::PoolExhausted => "pool_exhausted",
                        pms_types_economics::SponsorChargeError::DailyCapReached => "daily_cap",
                    };
                    crate::metrics::SPONSOR_REFUSALS
                        .with_label_values(&[asset_id.as_str(), reason])
                        .inc();
                    tracing::info!("⛽ Sponsored gas refused for {asset_id}: {e:?} (fee={fee})");
                    return Ok(PutResult::Rejected(format!(
                        "sponsor charge refused for {asset_id}: {e:?}"
                    )));
                }
                // Le débit a réussi : le bloc s'écrit, donc l'unité de quota est
                // due. Le `would_exceed` ci-dessus a été évalué sous le MÊME
                // `sponsor_pool_guard`, toujours tenu ici — aucune transaction
                // concurrente du même asset n'a pu consommer entre les deux.
                // Complémentaire du plafond journalier : celui-ci borne la perte
                // TOTALE de l'émetteur, le quota borne ce qu'UNE adresse peut en
                // extraire — sans lui, un attaquant seul épuise le budget du
                // jour et prive tous les vrais utilisateurs.
                self.sponsor_quota
                    .try_consume(asset_id, spender, per_address, now_ms);
                crate::metrics::SPONSOR_CHARGES
                    .with_label_values(&[asset_id.as_str()])
                    .inc();
                crate::metrics::SPONSOR_QUOTA_ENTRIES.set(self.sponsor_quota.len() as i64);
                tracing::debug!(
                    "⛽ Sponsored gas charged: {} −{} → disponible={} à_régler={} fenêtre={} (block {})",
                    asset_id,
                    fee,
                    pool.available(),
                    pool.settleable(),
                    pool.window_spent,
                    wb.id
                );
                sponsor_pool_updates.push(pool);
            }

            // ── Solde de la dette de la réserve (2.9) ─────────────────────
            if let Some((asset_id, burned)) = &sponsor_settle {
                let mut pool = match self.store.get_sponsor_pool(asset_id) {
                    Ok(Some(p)) => p,
                    Ok(None) => {
                        return Ok(PutResult::Rejected(format!(
                            "sponsor settle: reserve vanished for {asset_id}"
                        )));
                    }
                    Err(e) => {
                        return Ok(PutResult::Rejected(format!(
                            "sponsor settle pool read: {e}"
                        )));
                    }
                };
                pool.settled += *burned;
                tracing::info!(
                    "⛽ Sponsor reserve settled: {} −{} brûlés → réglé={} dette={} (block {})",
                    asset_id,
                    burned,
                    pool.settled,
                    pool.settleable(),
                    wb.id
                );
                sponsor_pool_updates.push(pool);
            }

            // ── Retrait : les dépôts baissent, la version avance ──────────
            if let Some((asset_id, withdrawn)) = &sponsor_withdraw {
                let mut pool = match self.store.get_sponsor_pool(asset_id) {
                    Ok(Some(p)) => p,
                    Ok(None) => {
                        return Ok(PutResult::Rejected(format!(
                            "sponsor withdraw: reserve vanished for {asset_id}"
                        )));
                    }
                    Err(e) => {
                        return Ok(PutResult::Rejected(format!(
                            "sponsor withdraw pool read: {e}"
                        )));
                    }
                };
                pool.deposited -= *withdrawn;
                // Compteur monotone : la signature qui vient d'être consommée
                // devient inutilisable, même si le créateur la rejoue.
                pool.version = pool.version.saturating_add(1);
                tracing::info!(
                    "⛽ Sponsor reserve withdrawn: {} −{} → déposé={} retirable={} v{} (block {})",
                    asset_id,
                    withdrawn,
                    pool.deposited,
                    pool.withdrawable(),
                    pool.version,
                    wb.id
                );
                sponsor_pool_updates.push(pool);
            }

            // ── Limites de transfert (0.35.0 A6) — application ──────────
            // Après les claims et le débit de réserve (plus aucun refus
            // possible), AVANT `apply_diff` : un premier crédit se juge sur
            // l'état d'avant ce bloc.
            if let Some(plan) = limit_plan.as_mut() {
                let (counters, credits) = self.transfer_limits.apply(plan);
                transfer_limit_writes.counters = counters;
                transfer_limit_writes.first_seen.extend(credits);
            }

            // ── Index des blocages (0.40.0 B3c) — sous le verrou du jour en
            // lecture (le plan des limites le tient) : le jour de création
            // est stable. Même crochet pour les payloads clairs et chiffrés.
            self.holder_rewards.note_delta(
                &spends,
                &creates,
                self.transfer_limits.chain_day(),
                &mut holder_reward_writes,
            );

            self.utxos.apply_diff(&spends, &creates).await;
        }
        // Le verrou du jour tombe APRÈS `apply_diff` : l'instantané d'activation
        // du délai (verrou en écriture) voit les soldes de ce bloc appliqués.
        drop(limit_plan);

        // ── Politique de récompense (0.40.0 B3b) — commit-point, là où plus
        // aucun refus n'est possible : calendrier en RAM et dans le batch du
        // bloc, verrous du calendrier rendus.
        if let Some(plan) = holder_reward_plan {
            self.commit_holder_reward_policy(plan, &wb.id, &mut holder_reward_writes);
        }

        // ── Jour du DAG (0.35.0 A6) — application ───────────────────────
        if let Some((guard, day)) = chain_day_guard.take() {
            let cooldown = runtime_cfg
                .as_ref()
                .map(|c| c.transfer_limits.cooldown_days())
                .unwrap_or(0);
            self.transfer_limits.advance_day(day, cooldown);
            transfer_limit_writes.chain_day = Some(day);
            // Les totaux de jeu des jours révolus disparaissent avec eux.
            self.game_settlement.advance_day(day);
            // Récompenses aux détenteurs (0.40.0 B3d) : clôture des périodes
            // finies, sur la config relue sous le verrou du jour (aucune mise à
            // jour de config n'est en vol : elles tiennent le jour en lecture),
            // AVANT la purge de l'index, qui en a besoin.
            let cfg_now = self.store.get_runtime_config().ok();
            self.close_holder_reward_periods(day, cfg_now.as_ref(), &wb.id, &mut holder_reward_writes)
                .await;
            // Index des blocages (0.40.0 B3c) : ce qui ne peut plus compter
            // pour une période ouverte sort de l'index.
            let purged = self.holder_rewards.purge(day, &mut holder_reward_writes);
            if purged > 0 {
                tracing::info!(target: "pms_holder_rewards", day, purged, "holder reward locks purged");
            }
            tracing::info!(target = "pms_limits", day, "chain day advanced");
            drop(guard);
        }

        // Relâche le lock d'émission (mint custodial 2.8 ou lot de jeu B1) DÈS
        // que la supply RAM est à jour (`apply_diff`) — et, pour un lot de jeu,
        // ses totaux du jour : une création concurrente du même asset lira les
        // nouvelles valeurs. No-op pour tout autre payload (guard = None).
        drop(asset_supply_guard);
        // Relâché DÈS que le solde RAM/durable du pool est cohérent, pour qu'un
        // bloc concurrent du même asset lise la nouvelle valeur.
        drop(sponsor_pool_guard);

        let t_utxo = t0.elapsed();

        // ============================================================
        // 5.b) Insert into ConcurrentDag (LOCK-FREE, IOTA-like)
        // ============================================================
        let t1 = std::time::Instant::now();

        // Dédup déjà faite plus haut (avant `apply_diff`) pour garantir
        // l'idempotence sans double-application du delta UTXO. À ce point le
        // bloc est garanti absent du DAG.

        // Extract the block id once — reused by finality bookkeeping, the
        // EventBus emit path, and per-block log lines. Lets us `move` the
        // full `block` and `sb` structs into their consumers below without
        // paying for another full clone on every call.
        let block_id: String = sb.id.clone();

        // Lock-free insertion into concurrent DAG (block is moved in, not cloned).
        self.dag.insert_block(block);
        // Verrou des mints natifs relâché APRÈS l'insertion dans le DAG (pas
        // seulement après `apply_diff`) : une seconde livraison du même bloc qui
        // l'attendait voit alors le bloc présent et ne re-consomme pas le budget
        // (re-check sous verrou dans la règle d'émission).
        drop(native_mint_guard);

        // Snapshot the post-insert children_count for each parent. The
        // consumer-side `append_blocks_batch` used to re-read these from
        // RocksDB on every batch — the multi_get_cf walk became the
        // dominant TPS-degradation cost as the DAG grew (parent blocks
        // age out of the memtable). Reading here is a lock-free
        // `AtomicU64::load`; the consumer writes the value verbatim,
        // and FIFO channel order guarantees the latest value persists.
        let parent_count_updates: Vec<(String, u64)> = sb
            .parents
            .iter()
            .map(|p| (p.clone(), self.dag.get_children_count(p)))
            .collect();

        // Spent outpoints were already claimed atomically BEFORE `apply_diff`
        // (double-spend guard above), so there is nothing to mark here anymore.

        // ============================================================
        // 6) FINALITY UPDATE (Milestone + k-depth)
        // ============================================================
        //
        // a) If this is a Milestone block, update last_milestone and mark it final
        // b) Run k-depth finalization for all blocks
        let mut newly_finalized: Vec<String> = Vec::new();
        // Collect reward UTXOs to add (done after lock to avoid async in lock)
        let mut reward_utxos: Vec<(pms_types::OutputId, pms_types::TxOutput, String, u64)> =
            Vec::new();
        {
            let mut finality = self.dag.finality.write();

            // a) Milestone handling
            if let Some(PayloadEnvelope::Plain(PlainPayload::Milestone {
                distribute_node_rewards,
                ..
            })) = &payload
            {
                finality.last_milestone = Some(block_id.clone());
                if finality.finalized.insert(block_id.clone()) {
                    newly_finalized.push(block_id.clone());
                }

                // Distribution des fees aux noeuds si demande
                if *distribute_node_rewards {
                    if let Ok(pool) = self.store.get_fee_pool() {
                        if pool > 0 {
                            if let Ok(miners) = self.store.get_all_miners() {
                                let total_blocks: u64 = miners.iter().map(|(_, c)| *c).sum();
                                if total_blocks > 0 {
                                    tracing::info!(
                                        "📤 Distributing {} sats to {} miners (total_blocks={})",
                                        pool,
                                        miners.len(),
                                        total_blocks
                                    );

                                    // Collecter les UTXOs a creer (sans await)
                                    for (idx, (node_pk, block_count)) in miners.iter().enumerate() {
                                        let share = pool * block_count / total_blocks;
                                        if share > 0 {
                                            let reward_address = self
                                                .store
                                                .get_node_reward_address(node_pk)
                                                .unwrap_or_else(|_| node_pk.clone());

                                            let amount = rust_decimal::Decimal::from(share)
                                                / rust_decimal::Decimal::from(100_000_000);
                                            let amount_str = format!("{:.8}", amount);

                                            let out_id = pms_types::OutputId {
                                                txid: block_id.clone(),
                                                index: idx as u32,
                                            };
                                            // rewards always PMS native
                                            let out = pms_types::TxOutput::new(
                                                reward_address.clone(),
                                                amount_str,
                                                None,
                                            );

                                            reward_utxos.push((
                                                out_id,
                                                out,
                                                node_pk.clone(),
                                                share,
                                            ));

                                            tracing::info!(
                                                "  → {} blocks = {} sats → {}",
                                                block_count,
                                                share,
                                                &reward_address[..20.min(reward_address.len())]
                                            );
                                        }
                                    }

                                    // Reset le pool et les compteurs
                                    if let Err(e) = self.store.reset_pool_and_counts() {
                                        tracing::error!("Failed to reset pool: {}", e);
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // b) K-depth finalization (INCREMENTAL)
            //
            // Instead of scanning ALL blocks in the DAG (O(N * BFS) per insert),
            // we only check ancestors of the newly inserted block. These are the
            // only blocks that could have gained a new descendant (the new block
            // itself or its subtree). This reduces the cost from O(N * k) to O(k^2).
            let depth_k = finality.depth_k;
            if depth_k > 0 {
                let ancestors = self.dag.ancestors_within_depth(&block_id, depth_k);

                for ancestor_id in ancestors {
                    if finality.finalized.contains(&ancestor_id) {
                        continue;
                    }

                    let confirmations = self.dag.count_descendants(&ancestor_id, depth_k);
                    if confirmations >= depth_k {
                        finality.finalized.insert(ancestor_id.clone());
                        newly_finalized.push(ancestor_id);
                    }
                }
            }
        }

        let t_dag = t1.elapsed();

        // ============================================================
        // 6.c) Creer les UTXOs de recompense (apres le lock finality)
        // ============================================================
        for (out_id, out, node_pk, share) in reward_utxos {
            // Ajouter a UTXO RAM (async est ok ici, hors du lock)
            self.utxos.add(out_id, out.clone()).await;

            // Emettre un evenement
            self.event_bus.emit(PmsEvent::NodeRewardDistributed {
                node_pk,
                address: out.address,
                amount_sats: share,
                milestone_id: sb.id.clone(),
            });
        }

        // ============================================================
        // 7) BACK-PRESSURE: Send to background persist channel
        // ============================================================
        // A financial system must NEVER silently drop blocks. We block on
        // `send().await` without a timeout so a saturated persist pipeline
        // propagates back-pressure all the way to the HTTP caller instead of
        // producing a fake `Inserted` acknowledgement for a block that was
        // never queued to RocksDB.
        //
        // While blocked we log every second so a stall is visible in logs.
        // A closed channel means the background task has died — that is a
        // fatal, unrecoverable condition for this request, so we return an
        // error instead of pretending the block was persisted.
        use crate::background_persist::PersistJob;
        // `sb` is moved into the job — previously we paid for a full
        // `StoredBlock` clone here (including the payload_json, which can be
        // 10-100 KB for encrypted blocks). The pre-extracted `block_id` above
        // covers everything that still needs a stable string reference below.
        let payload_json_for_event = sb.payload_json.clone().unwrap_or_default();
        // Taille du delta (inputs dépensés + outputs créés) pour
        // `pms_tx_total` / `pms_balance_updates_total`, comptés au succès.
        let balance_updates = delta
            .as_ref()
            .map(|d| (d.spend.len() + d.create.len()) as u64)
            .unwrap_or(0);
        let job = PersistJob {
            transfer_limit_writes: (!transfer_limit_writes.is_empty())
                .then_some(transfer_limit_writes),
            game_settlement_writes,
            authority_request_write,
            holder_reward_writes: (!holder_reward_writes.is_empty()).then_some(holder_reward_writes),
            sponsor_pool_updates,
            block: sb,
            delta,
            newly_finalized,
            parent_count_updates,
        };
        let send_start = std::time::Instant::now();
        {
            let send_fut = self.persist_tx.send(job);
            tokio::pin!(send_fut);

            let mut warn_interval = tokio::time::interval(std::time::Duration::from_secs(1));
            // `interval`'s first tick fires immediately; consume it so warnings
            // only start after ~1s of real blocking.
            warn_interval.tick().await;

            loop {
                tokio::select! {
                    biased;
                    result = &mut send_fut => {
                        match result {
                            Ok(()) => {
                                let elapsed = send_start.elapsed();
                                if elapsed >= std::time::Duration::from_millis(500) {
                                    let elapsed_ms = elapsed.as_millis() as u64;
                                    tracing::warn!(
                                        target = "pms_persist",
                                        block_id = %block_id,
                                        elapsed_ms,
                                        "persist_tx.send was back-pressured",
                                    );
                                    // v0.8.0: signal the resource guard
                                    // (pms-server side) so it arms read-only
                                    // mode proactively. Without this, the
                                    // 5 s queue-depth sampler misses sub-5s
                                    // saturations entirely — testnet
                                    // 2026-05-04 logged 6728 of these in
                                    // 24 h with 0 read-only auto-arms.
                                    crate::back_pressure::record_event(elapsed_ms);
                                }
                                break;
                            }
                            Err(_closed) => {
                                tracing::error!(
                                    target = "pms_persist",
                                    block_id = %block_id,
                                    "Persist channel closed — background task died. \
                                     Block NOT persisted. Returning error so caller can retry.",
                                );
                                return Err(anyhow::anyhow!(
                                    "persist pipeline down: background task is not running"
                                ));
                            }
                        }
                    }
                    _ = warn_interval.tick() => {
                        static STALL_COUNT: std::sync::atomic::AtomicU64 =
                            std::sync::atomic::AtomicU64::new(0);
                        let count = STALL_COUNT
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                        // The interval ticks once per second after consuming
                        // the immediate first tick above, so each fire here
                        // means "we've been blocked for ~1 more second".
                        crate::metrics::PERSIST_STALL_SECONDS.inc();
                        tracing::error!(
                            target = "pms_persist",
                            block_id = %block_id,
                            elapsed_ms = send_start.elapsed().as_millis() as u64,
                            total_stalls = count,
                            "persist_tx.send still pending — RocksDB pipeline saturated. \
                             Caller is being back-pressured until the queue drains.",
                        );
                    }
                }
            }
        }

        let t_send = send_start.elapsed();
        let t_total = t0.elapsed();

        // Per-stage cumulative timing counters. Pair with `pms_persist_blocks_total`
        // to compute average µs/block per stage between two scrapes — that's
        // what `test_tps_degradation_profile` does to identify which stage
        // grows over time as the UTXO/DAG state expands.
        let stage_us = &crate::metrics::PERSIST_STAGE_US;
        stage_us
            .with_label_values(&["parents"])
            .inc_by(t_parents.as_micros() as u64);
        stage_us
            .with_label_values(&["utxo_val"])
            .inc_by(t_utxo_val.as_micros() as u64);
        stage_us
            .with_label_values(&["dag_val"])
            .inc_by(t_dag_val.as_micros() as u64);
        stage_us
            .with_label_values(&["utxo_ram"])
            .inc_by(t_utxo.as_micros() as u64);
        stage_us
            .with_label_values(&["dag_insert"])
            .inc_by(t_dag.as_micros() as u64);
        stage_us
            .with_label_values(&["send"])
            .inc_by(t_send.as_micros() as u64);
        crate::metrics::PERSIST_BLOCKS_TOTAL.inc();

        // Sample the same timing into the trace log every 500 blocks for
        // human-readable post-mortems. The Prometheus counters above are
        // the canonical source for dashboards and the profile test.
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let count = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if count.is_multiple_of(500) {
            tracing::info!(
                target = "pms_perf",
                block_id = %block_id,
                parents_us = t_parents.as_micros() as u64,
                utxo_val_us = t_utxo_val.as_micros() as u64,
                dag_val_us = t_dag_val.as_micros() as u64,
                utxo_ram_us = t_utxo.as_micros() as u64,
                dag_insert_us = t_dag.as_micros() as u64,
                send_us = t_send.as_micros() as u64,
                total_us = t_total.as_micros() as u64,
                "persist_block timing (µs)"
            );
        }

        // ============================================================
        // 8) Succes global - Client gets response BEFORE disk write
        // ============================================================

        // Incrementer le compteur de blocs pour ce mineur (node rewards)
        if !wb.signer_pk_hex.trim().is_empty() {
            if let Err(e) = self.store.increment_node_block_count(&wb.signer_pk_hex) {
                tracing::warn!("Failed to increment node block count: {}", e);
            }
        }

        if balance_updates > 0 {
            let ledger = self.ledger_label();
            crate::metrics::TX_TOTAL.with_label_values(&[ledger]).inc();
            crate::metrics::BALANCE_UPDATES_TOTAL
                .with_label_values(&[ledger])
                .inc_by(balance_updates);
        }

        // ============================================================
        // 9) Emettre BlockPersisted sur l'EventBus (SSE activity stream)
        // ============================================================
        {
            let (payload_type, involved) = match &payload {
                Some(PayloadEnvelope::Plain(plain)) => {
                    let ptype = plain_payload_type_str(plain);
                    let addrs = pms_wallet::history::collect_involved_addresses(plain);
                    (ptype, addrs)
                }
                Some(PayloadEnvelope::Encrypted(_)) => ("Encrypted", vec![]),
                None => ("Empty", vec![]),
            };
            let ts_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            self.event_bus.emit(PmsEvent::BlockPersisted {
                block_id,
                ts_ms,
                payload_type: payload_type.to_string(),
                involved_addresses: involved,
                payload_json: payload_json_for_event,
            });
        }

        Ok(PutResult::Inserted)
    }
}

/// Décision single-writer FAIL-CLOSED (audit H-4, v0.9.0).
///
/// Appelée quand `policy.enforce_single_writer == true` :
/// - **Active set non vide** : le signataire du bloc doit en faire partie.
/// - **Active set vide** : refus de TOUS les blocs en Testnet/Mainnet
///   (config corrompue ou clé bootstrap absente — on ne doit jamais ouvrir
///   l'écriture à n'importe quel auto-signataire) ; toléré en mode Dev pur
///   uniquement (aucune clé coordinator configurée, par design), avec warn.
///
/// Fonction pure pour rester unit-testable sans monter un CoreAdapter.
fn single_writer_gate(
    accepted_signer_keys: &std::collections::HashSet<String>,
    signer_pk_hex: &str,
    is_dev_mode: bool,
) -> Result<(), String> {
    if accepted_signer_keys.is_empty() {
        if is_dev_mode {
            tracing::warn!(
                "single_writer: empty active key set in Dev mode — enforcement skipped (fail-open by design in Dev only)"
            );
            return Ok(());
        }
        tracing::error!(
            "🚨 single_writer FAIL-CLOSED: enforce_single_writer=true but the active \
             coordinator key set is EMPTY (missing bootstrap key or corrupted rotation \
             state). Refusing all blocks until the configuration is fixed."
        );
        return Err(
            "no active coordinator key configured — all blocks refused (fail-closed)".to_string(),
        );
    }
    let signer = signer_pk_hex.trim().to_string();
    if !accepted_signer_keys.contains(&signer) {
        return Err(format!(
            "signer {signer} is not in the active coordinator key set ({} keys)",
            accepted_signer_keys.len()
        ));
    }
    Ok(())
}

/// A [`pms_errors::ValidationError`] of the `TxUtxo` validation as a
/// refusal: its kind (API code) and the consensus reason.
pub(super) fn utxo_rejection(e: pms_errors::ValidationError) -> pms_interface::TxRejection {
    pms_interface::TxRejection::new(tx_reject_kind(&e), format!("utxo validation failed: {e}"))
}

/// The API kind of a [`pms_errors::ValidationError`] raised by
/// `validate_transaction_full` (0.38.0 B7b).
fn tx_reject_kind(e: &pms_errors::ValidationError) -> pms_interface::TxRejectKind {
    use pms_errors::ValidationError as V;
    use pms_interface::TxRejectKind as K;
    match e {
        V::DoubleSpend | V::MissingInput | V::OutputAlreadySpent { .. } => K::DoubleSpend,
        V::OutputTimeLocked { .. } => K::TimeLocked,
        V::InvalidSignature(_)
        | V::OwnershipMismatch { .. }
        | V::SpendConditionNotMet { .. }
        | V::InvalidSpendCondition { .. } => K::Unauthorized,
        V::AddressFrozen(_) => K::Frozen,
        V::InvalidOutputAddress { .. } | V::InvalidDestinationAddress => K::InvalidAddress,
        V::AssetBalanceMismatch { .. }
        | V::InsufficientFunds
        | V::InvalidAmount { .. }
        | V::FeeTooHigh { .. }
        | V::MissingOutput => K::Unbalanced,
        V::TooManyInputs | V::TooManyOutputs | V::TxTooLarge | V::PayloadTooLarge => K::TooLarge,
        // Listed, not `_`: a new variant must be classified here (its API
        // code is a client contract).
        V::ParentMissing(_)
        | V::DuplicateParents
        | V::SelfParent
        | V::TooManyParents(_)
        | V::NotEnoughParents
        | V::BadGenesis
        | V::CycleDetected
        | V::InvalidGenesis(_)
        | V::InvalidDifficulty { .. }
        | V::UnauthorizedMint { .. }
        | V::MintAmountTooHigh { .. }
        | V::InvalidFeeRecipient { .. }
        | V::Other(_)
        | V::InvalidPlatformSignature { .. }
        | V::MissingPlatformSignature
        | V::ProdKeyInDevMode { .. }
        | V::ConfigError(_)
        | V::TokenNotRegistered(_)
        | V::UnauthorizedTokenMint(_)
        | V::MaxSupplyExceeded(_)
        | V::InsufficientCollateral(_)
        | V::TokenAlreadyExists(_) => K::Other,
    }
}

#[cfg(test)]
mod single_writer_tests {
    use super::single_writer_gate;
    use std::collections::HashSet;

    fn set(keys: &[&str]) -> HashSet<String> {
        keys.iter().map(|k| k.to_string()).collect()
    }

    #[test]
    fn empty_active_set_rejects_everything_in_prod() {
        let r = single_writer_gate(&set(&[]), "04anykey", false);
        println!("empty set / prod: {r:?}");
        let err = r.expect_err("must fail closed");
        assert!(err.contains("fail-closed"), "got: {err}");
    }

    #[test]
    fn empty_active_set_tolerated_in_dev() {
        let r = single_writer_gate(&set(&[]), "04anykey", true);
        println!("empty set / dev: {r:?}");
        assert!(r.is_ok());
    }

    #[test]
    fn signer_in_active_set_accepted() {
        let r = single_writer_gate(&set(&["04coord"]), "04coord", false);
        println!("signer in set: {r:?}");
        assert!(r.is_ok());
    }

    #[test]
    fn signer_outside_active_set_rejected_even_in_dev() {
        // Dès qu'un active set existe, il s'applique aussi en Dev.
        let r = single_writer_gate(&set(&["04coord"]), "04attacker", true);
        println!("foreign signer / dev: {r:?}");
        assert!(r.is_err());
    }

    #[test]
    fn signer_whitespace_trimmed() {
        let r = single_writer_gate(&set(&["04coord"]), "  04coord  ", false);
        println!("trimmed signer: {r:?}");
        assert!(r.is_ok());
    }
}
