//! Saisie et inversion au consensus sous `closed_loop` (0.35.0 A8) : déplacer,
//! jamais créer.
//!
//! `Seize` et `Reverse` sont des payloads de conformité signés par le
//! Coordinator qui dépensent des UTXOs existants et en créent d'autres. Avant
//! 0.35.0 A8, le consensus ne vérifiait que la signature et la présence
//! d'inputs et d'outputs : un `Seize` brut qui prenait 1 000 PMS pouvait en
//! verser 2 000, soit un mint de PMS natif hors de tout budget — sous
//! `closed_loop`, une brèche de l'invariant « la supply ne dépasse jamais le
//! plafond ». Rien ne vérifiait non plus que les inputs existaient.
//!
//! Règle, sous `closed_loop` (config du ledger illisible ⇒ appliquée) :
//! 1. chaque input est un UTXO non dépensé, cité une seule fois, qui n'est pas
//!    une réserve de sponsorisation (`spool1…` : son compteur de pool ne suivrait
//!    pas) ;
//! 2. `Seize` : chaque input appartient à `from_address` (identité d'adresse,
//!    formes hex et bech32m confondues) — l'acte journalisé est l'acte exécuté ;
//! 3. `Reverse` : chaque input est un output du bloc `original_block_id` ;
//! 4. conservation PAR ACTIF, montants lus comme ceux d'un `TxUtxo`, sommes
//!    vérifiées contre le débordement : `Σ outputs = Σ inputs` ; pour un actif
//!    à démurrage, la valeur d'un input est sa valeur EFFECTIVE à l'horloge du
//!    bloc et `Σ outputs ≤ Σ inputs effectifs` (la décote n'est pas rendue
//!    neuve) ;
//! 5. les outputs passent la validation des conditions de dépense
//!    (`validate_output_conditions`) : pas d'output indépensable.
//!
//! **Pourquoi seulement sous `closed_loop`.** Un suiveur rejoue l'historique
//! par `persist_block`. Avant A8, `/admin/compliance/reverse` rendait les
//! inputs d'origine frais compris : une inversion déjà dans un DAG `open`
//! (testnet) ne conserverait pas la valeur et serait refusée au rejeu, ce qui
//! ferait diverger le suiveur. Aucun réseau n'est entré en `closed_loop` avant
//! cette règle ; en profil `open`, le Coordinator peut de toute façon minter.
//!
//! Le handler `/admin/compliance/reverse` rend désormais les inputs d'origine
//! moins ce que la transaction a brûlé, dans les deux profils.
//!
//! Les points 1 (existence, unicité) et 4 (conservation, démurrage, sommes
//! contrôlées) réutilisent la validation canonique des transactions
//! ([`crate::validations::transactions`]) ; ce module n'ajoute que le profil,
//! le lien au payload et l'exclusion des réserves.

use pms_types::{OutputId, PayloadEnvelope, PlainPayload, SPONSOR_POOL_PREFIX};

use crate::CoreAdapter;
use pms_interface::NetDagAdapter;
use crate::validations::ownership::address_identity;
use crate::validations::transactions::{check_conservation, fetch_spent_outputs};

fn id(o: &OutputId) -> String {
    format!("{}#{}", o.txid, o.index)
}

impl<S> CoreAdapter<S>
where
    S: pms_storage::EngineStorage,
{
    /// Vérifie, sous `closed_loop`, qu'un `Seize` ou un `Reverse` déplace des
    /// UTXOs existants sans rien créer ni détruire (cf. la doc du module) ;
    /// `Ok(())` pour tout autre payload. `now_ms` : l'horloge du bloc (valeur
    /// effective des actifs à démurrage). `Err` : raison du rejet.
    ///
    /// Appelée par `persist_block` après le gate structurel et AVANT toute
    /// écriture (journal de conformité compris) — pour les blocs de
    /// `/submit/block` et du P2P comme pour ceux des handlers. Réutilise la
    /// résolution d'inputs et la conservation canoniques des transactions
    /// (`fetch_spent_outputs`, `check_conservation`), sans brûlage natif.
    pub(super) async fn validate_compliance_move(
        &self,
        payload: Option<&PayloadEnvelope>,
        now_ms: u64,
    ) -> Result<(), String> {
        let (label, inputs, outputs, owner, origin) = match payload {
            Some(PayloadEnvelope::Plain(PlainPayload::Seize {
                from_address,
                inputs,
                outputs,
                ..
            })) => ("Seize", inputs, outputs, Some(address_identity(from_address)), None),
            Some(PayloadEnvelope::Plain(PlainPayload::Reverse {
                original_block_id,
                inputs,
                outputs,
                ..
            })) => ("Reverse", inputs, outputs, None, Some(original_block_id.as_str())),
            _ => return Ok(()),
        };
        // Fail-closed : sans config lisible, on ne prouve pas le profil.
        if !self.closed_loop_status().unwrap_or(true) {
            return Ok(());
        }
        crate::validations::conditions::validate_output_conditions(outputs)
            .map_err(|e| format!("{label}: {e}"))?;
        let spent = fetch_spent_outputs(&self.utxos, inputs)
            .await
            .map_err(|e| format!("{label}: {e}"))?;
        for (inp, utxo) in inputs.iter().zip(&spent) {
            if let Some(origin) = origin {
                if inp.out.txid != origin {
                    return Err(format!(
                        "{label}: input {} is not an output of the reversed block {origin}",
                        id(&inp.out)
                    ));
                }
            }
            if utxo.address.starts_with(SPONSOR_POOL_PREFIX) {
                return Err(format!("{label}: input {} is a sponsorship reserve", id(&inp.out)));
            }
            if owner.as_ref().is_some_and(|o| address_identity(&utxo.address) != *o) {
                return Err(format!(
                    "{label}: input {} does not belong to the seized address",
                    id(&inp.out)
                ));
            }
        }
        check_conservation(&spent, outputs, &self.demurrage_rates(&spent), now_ms, false)
            .map_err(|e| format!("{label}: outputs must conserve the inputs per asset — {e}"))
    }
}
