//! Messages “sur le fil” (wire format) — JSON ligne par ligne.
//! MVP: on diffuse directement le bloc complet (pas de INV/GET).
//! Pourquoi ? Moins d’allers-retours, plus simple à intégrer au début.

use pms_types::BlockMetadata;
use pms_wire::WireBlock;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub enum NetMsg {
    // Handshake
    Hello {
        proto: u16,      // version protocole
        node_id: String, // ident peer (aléatoire au boot)
        nonce: u64,      // anti-rejeu sur connexion ; défi de `HelloAuth` (A5b)
        ping_ms: u32,    // intervalle ping
        /// L'émetteur demande la preuve de possession de `node_id` du pair
        /// (`HelloAuth`, 0.35.0 A5b). Absent chez un nœud ancien ou un client
        /// de test : on ne lui envoie alors pas de `HelloAuth`.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        wants_auth: bool,
    },
    HelloAck {
        ok: bool,
        reason: Option<String>,
    },
    /// Preuve de possession de la clé annoncée dans `Hello.node_id` (0.35.0
    /// A5b) : signature ECDSA (DER base64) de `p2p_auth_message(network_id,
    /// nonce du Hello REÇU, node_id de l'émetteur)`. Toujours envoyée après le
    /// `Hello` du pair ; exigée sous `closed_loop`. Un nœud ancien l'ignore
    /// (variante inconnue = une erreur de parsing tolérée).
    HelloAuth {
        sig: String,
    },

    /// Ping/Pong pour santé de connexion (facultatif en MVP).
    Ping,
    Pong,

    /// Diffusion d’un bloc complet (forme persistable).
    /// On évite d’exposer des types internes du core ici.
    Block {
        id: String,
        parents: Vec<String>,
        payload_json: Option<String>,
        nonce: u64,
        network_id: String,
        protocol_version: u16,
        signer_pk_hex: String,
        signature_hex: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metadata: Option<Box<BlockMetadata>>,
    },
    // --- rattrapage / sync ciblé ---
    /// Demande les tips connues du pair (bornées)
    GetTips {
        limit: usize,
    },
    /// Réponse avec une liste d’ids (pas de payload)
    Tips {
        ids: Vec<String>,
    },

    /// Annonce légère d’un inventaire de blocs (ids)
    Inv {
        ids: Vec<String>,
    },

    /// Demande le bloc complet par id
    GetBlock {
        id: String,
    },
    /// Demande plusieurs blocs complets par ids (batching)
    GetBlocks {
        ids: Vec<String>,
    },
    /// Réponse avec un lot (borné) de blocs complets
    Blocks {
        blocks: Vec<WireBlock>,
    },
}
