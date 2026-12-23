//! Peer connection handling: handshake, message processing loop, read/write tasks.

use super::{PeerState, Server};
use crate::limits::{
    HANDSHAKE_TIMEOUT_MS, MAX_ANNOUNCED_IDS, MAX_BLOCKS_BATCH, MAX_LINE_BYTES, MAX_PARSE_ERRORS,
    MAX_TIPS_PER_REQUEST, PING_EVERY_MS, RATE_BURST, RATE_MSGS_PER_SEC,
    WRITER_DRAIN_TIMEOUT_MS,
};
use crate::rate::TokenBucket;
use pms_network::messages::NetMsg;
use pms_wire::WireBlock;
use rand::random;
use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::time::Instant;

/// Vérifications de `HelloAuth` tolérées par connexion avant déconnexion
/// (anti-DoS : chacune coûte une vérification ECDSA).
const MAX_PROOF_CHECKS: u8 = 2;

impl Server {
    /// Lance une connexion P2P déjà ouverte (sortante, ou injectée par un
    /// test) : `run_peer` sans créneau de `max_connections`.
    pub async fn handle_new_peer_from_io<R, W>(
        self: &Arc<Self>,
        reader_io: R,
        writer_io: W,
        sa: SocketAddr,
        is_inbound: bool,
    ) -> anyhow::Result<()>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        self.run_peer(reader_io, writer_io, sa, is_inbound, None).await;
        Ok(())
    }

    /// Handles the initialization and management of a new peer connection.
    ///
    /// This function performs tasks associated with managing a new peer that connects to the server,
    /// including setup for incoming (read) and outgoing (write) I/O streams, initial handshake, and
    /// communication management.
    ///
    /// # Arguments
    /// - `reader_io`: The reader that manages input from the connected peer. It must implement `AsyncRead`, `Unpin`,
    ///   `Send`, and have a static lifetime.
    /// - `writer_io`: The writer that manages output to the connected peer. It must implement `AsyncWrite`, `Unpin`,
    ///   `Send`, and have a static lifetime.
    /// - `sa`: The socket address (IP and port) associated with the peer connection.
    ///
    /// # Return
    /// Returns an `anyhow::Result<()>` that indicates success or any error that occurred during the handling
    /// of the peer connection.
    ///
    /// # Behavior
    /// - Initializes a bounded MPSC channel for outgoing messages to the peer.
    /// - Registers the peer connection in the server's peer state (`PeerState`), including:
    ///     - A token bucket for rate-limiting messages.
    ///     - A counter for tracking parse errors.
    ///     - A timestamp for the last activity with the peer.
    /// - Sends an initial `Hello` message to the peer over a unicast channel.
    ///
    /// - Spawns two asynchronous tasks:
    ///     1. **Write Task:**
    ///         - Listens for outgoing messages (`NetMsg`) from the MPSC channel.
    ///         - Serializes messages to JSON and writes them to the output stream.
    ///         - Handles graceful stream shutdown and peer removal from the state when the peer disconnects.
    ///     2. **Read Task:**
    ///         - Reads incoming messages line-by-line using a buffered reader (`BufReader`).
    ///         - Enforces a handshake protocol to ensure peers communicate with the correct protocol version (`proto == 1`).
    ///         - Disconnects peers that violate expected patterns (e.g., overly long messages, too many parse errors, or
    ///           sending messages before a handshake is completed).
    ///         - Processes specific received `NetMsg` messages:
    ///             - **Ping:** Responds with `Pong` while respecting a rate limit.
    ///             - **Pong:** Handles Pong acknowledgments for tracking peer latency.
    ///             - **Block:** Validates and persists new blocks, broadcasting valid blocks to other peers.
    ///             - **Hello / HelloAck:** Handles the handshake process to establish or accept a connection, requesting
    ///               additional tips if needed.
    ///             - Any other invalid or unexpected messages cause the peer to be disconnected.
    ///
    /// # Error Handling
    /// - Gracefully handles invalid or unexpected inputs:
    ///     - Peers that send messages larger than `MAX_LINE_BYTES` are disconnected.
    ///     - Peers that exceed `MAX_PARSE_ERRORS` are disconnected.
    ///     - If the handshake is not completed within `HANDSHAKE_TIMEOUT_MS`, the connection is terminated.
    /// - Logs detailed error and connection status information for debugging and monitoring.
    ///
    /// # Note
    /// - This function uses `tokio::spawn` to manage the read and write tasks for the peer in parallel.
    /// - Removes peers from the server's state (`self.peers`) when they disconnect or are forcibly removed.
    /// - Implements basic anti-abuse measures such as rate-limiting and error thresholds.
    ///
    /// # Créneau et fin de connexion (0.38.0 B7e)
    ///
    /// `permit` est le créneau
    /// de `max_connections` d'une connexion entrante admise par le listener
    /// (`admit_inbound`) : la tâche de lecture le tient jusqu'à la fin de la
    /// connexion, écriture comprise (0.38.0 B7e ; avant, le TCP n'en prenait
    /// aucun et le TLS le rendait dès les tâches lancées).
    ///
    /// La connexion se termine quand la lecture s'arrête (EOF, erreur, délai,
    /// pair renvoyé) OU quand l'écriture s'arrête (socket cassée). Alors le pair
    /// est retiré de `peers` : sa file se ferme, l'écriture la vide (au plus
    /// [`WRITER_DRAIN_TIMEOUT_MS`]) puis s'arrête, et alors seulement le
    /// créneau est rendu. Un pair qui ferme son sens d'écriture ne garde donc
    /// plus son créneau.
    pub(super) async fn run_peer<R, W>(
        self: &Arc<Self>,
        reader_io: R,
        writer_io: W,
        sa: SocketAddr,
        is_inbound: bool,
        permit: Option<super::listener::InboundSlot>,
    ) where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let conn_id = self.next_conn_id.fetch_add(1, Ordering::Relaxed);
        // On encapsule le reader dans un BufReader pour faire des `read_line` efficaces.
        let (tx_out, mut rx_out) = mpsc::channel::<Arc<str>>(self.per_peer_queue_cap);

        self.peers.insert(
            sa,
            PeerState {
                conn_id,
                tx: tx_out,
                bucket: TokenBucket::new(RATE_MSGS_PER_SEC, RATE_BURST),
                parse_errors: 0,
                is_inbound,
                handshaked: false,
                authenticated: false,
            },
        );

        // Le nonce de NOTRE Hello est le défi que le pair doit signer
        // (`HelloAuth`) pour prouver la clé qu'il annonce (0.35.0 A5b).
        let challenge = random::<u64>();
        let hello = NetMsg::Hello {
            proto: 1,
            node_id: self.node_id.clone(),
            nonce: challenge,
            ping_ms: PING_EVERY_MS,
            wants_auth: true,
        };
        let _ = self.unicast(&sa, hello).await;

        let write_deadline = Duration::from_millis(self.peer_write_timeout_ms);
        let writer = tokio::spawn(async move {
            // Wrap in BufWriter to batch multiple messages before flushing.
            // This reduces TLS record overhead from per-message to periodic (5ms).
            let mut writer = tokio::io::BufWriter::new(writer_io);
            let mut flush_interval = tokio::time::interval(Duration::from_millis(5));
            flush_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

            loop {
                tokio::select! {
                    biased;
                    msg = rx_out.recv() => {
                        match msg {
                            Some(line) => {
                                // Un pair qui ne lit plus bloque l'écriture : passé
                                // `peer_write_timeout_ms`, la connexion se termine et
                                // rend son créneau (0.40.0).
                                let write = async {
                                    writer.write_all(line.as_bytes()).await?;
                                    writer.write_all(b"\n").await
                                };
                                if !written_within(write_deadline, write, &sa).await {
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                    _ = flush_interval.tick() => {
                        if !written_within(write_deadline, writer.flush(), &sa).await {
                            break;
                        }
                    }
                }
            }
            let _ = writer.shutdown().await;
        });

        let mut handshaked = false;
        // Poignée de main authentifiée (0.35.0 A5b). Clé annoncée par le pair,
        // son défi (nonce de SON Hello) et s'il veut notre preuve ; preuve du
        // pair vérifiée (`HelloAuth` sur NOTRE défi, nous désignant comme
        // vérifieur, clé dans `allowed_node_keys`).
        //
        // ORDRE : le dialer (connexion sortante) prouve le premier ; le côté
        // entrant ne signe qu'APRÈS avoir vérifié la preuve du dialer. Un
        // attaquant ne peut donc pas se servir d'un nœud autorisé comme oracle
        // de signature (relais du défi d'une victime) : ce nœud ne signe rien
        // pour qui ne s'est pas prouvé, et il ne compose que vers ses pairs
        // configurés.
        let mut peer_node_id: Option<String> = None;
        let mut peer_challenge: Option<(u64, bool)> = None;
        let mut authenticated = false;
        let mut proof_sent = false;
        let mut proof_checks: u8 = 0;
        let handshake_deadline = Instant::now() + Duration::from_millis(HANDSHAKE_TIMEOUT_MS);
        let mut reader = tokio::io::BufReader::new(reader_io);

        let this = Arc::clone(self);
        tokio::spawn(async move {
            let mut writer = writer;
            let mut writer_done = false;
            let mut line = String::new();
            // Idle timeout: disconnect peers that send nothing for 60s
            let idle_timeout = Duration::from_secs(60);

            loop {
                // Avant la poignée de main, le délai de lecture EST le délai de
                // handshake : une socket muette ne tient plus un créneau 60 s.
                let wait = if handshaked {
                    idle_timeout
                } else {
                    handshake_deadline.saturating_duration_since(Instant::now())
                };
                // Une écriture arrêtée (socket cassée) termine la connexion.
                let read_result = tokio::select! {
                    r = tokio::time::timeout(wait, reader.read_line(&mut line)) => r,
                    _ = &mut writer => {
                        writer_done = true;
                        break;
                    }
                };

                let bytes_read = match read_result {
                    Ok(Ok(n)) if n > 0 => n,
                    Ok(Ok(_)) => break,  // EOF
                    Ok(Err(_)) => break, // Read error
                    Err(_) => {
                        // Timeout: peer idle too long
                        tracing::debug!("Peer {} idle timeout ({}s)", sa, idle_timeout.as_secs());
                        break;
                    }
                };
                let _ = bytes_read;
                {
                    if !handshaked && Instant::now() > handshake_deadline {
                        break;
                    }

                    if line.len() > MAX_LINE_BYTES {
                        break;
                    }

                    let parsed = serde_json::from_str::<NetMsg>(&line);
                    if parsed.is_err() {
                        if let Some(mut pe) = this.peers.get_mut(&sa) {
                            pe.parse_errors = pe.parse_errors.saturating_add(1);
                            if pe.parse_errors > MAX_PARSE_ERRORS {
                                break;
                            }
                        }
                        line.clear();
                        continue;
                    }
                    let msg = parsed.unwrap();

                    // Add general log for incoming message type
                    tracing::trace!(peer = %sa, ?msg, "recv msg");

                    // Preuve du pair (`HelloAuth`), avant OU après la poignée de
                    // main (le profil a pu passer en `closed_loop` depuis). Au
                    // plus MAX_PROOF_CHECKS vérifications ; invalide = ignorée,
                    // le délai de handshake tranche.
                    if let NetMsg::HelloAuth { sig } = &msg {
                        if !authenticated {
                            proof_checks = proof_checks.saturating_add(1);
                            if proof_checks > MAX_PROOF_CHECKS {
                                break;
                            }
                            if this.peer_proof_valid(peer_node_id.as_deref(), challenge, sig) {
                                authenticated = true;
                                this.reply_proof(&sa, is_inbound, &peer_node_id, peer_challenge, &mut proof_sent).await;
                                if handshaked {
                                    if let Some(mut pe) = this.peers.get_mut(&sa) {
                                        pe.authenticated = true;
                                    }
                                } else {
                                    this.complete_handshake(&sa, true).await;
                                    handshaked = true;
                                }
                            }
                        }
                        line.clear();
                        continue;
                    }

                    if !handshaked {
                        match msg {
                            NetMsg::Hello {
                                proto,
                                node_id,
                                nonce,
                                wants_auth,
                                ..
                            } => {
                                if proto != 1 {
                                    let _ = this
                                        .unicast(
                                            &sa,
                                            NetMsg::HelloAck {
                                                ok: false,
                                                reason: Some("bad proto".into()),
                                            },
                                        )
                                        .await;
                                    break;
                                }
                                if node_id == this.node_id {
                                    let _ = this
                                        .unicast(
                                            &sa,
                                            NetMsg::HelloAck {
                                                ok: false,
                                                reason: Some("loopback".into()),
                                            },
                                        )
                                        .await;
                                    break;
                                }
                                if peer_node_id.is_some() {
                                    // Second Hello (ex. `dial`) : l'identité et
                                    // le défi restent ceux du premier.
                                    line.clear();
                                    continue;
                                }
                                peer_node_id = Some(node_id.clone());
                                peer_challenge = Some((nonce, wants_auth));
                                // Le dialer prouve le premier.
                                if !is_inbound && wants_auth && !proof_sent {
                                    this.send_hello_auth(&sa, nonce, &node_id).await;
                                    proof_sent = true;
                                }
                                if this.p2p_auth_required() {
                                    if !this.node_key_allowed(&node_id) {
                                        tracing::warn!(peer = %sa, "P2P: node key not in allowed_node_keys (closed_loop)");
                                        let _ = this
                                            .unicast(
                                                &sa,
                                                NetMsg::HelloAck {
                                                    ok: false,
                                                    reason: Some("node key not allowed".into()),
                                                },
                                            )
                                            .await;
                                        break;
                                    }
                                    // Attend la preuve (HelloAuth) avant d'accepter.
                                    line.clear();
                                    continue;
                                }
                                this.complete_handshake(&sa, false).await;
                                handshaked = true;
                                line.clear();
                                continue;
                            }
                            NetMsg::HelloAck { ok, .. } => {
                                if !ok {
                                    break;
                                }
                                // Sous `closed_loop`, un HelloAck ne remplace
                                // pas la preuve : il n'achève rien.
                                if this.p2p_auth_required() {
                                    line.clear();
                                    continue;
                                }
                                this.complete_handshake(&sa, false).await;
                                handshaked = true;
                                line.clear();
                                continue;
                            }
                            _ => {
                                break;
                            }
                        }
                    }

                    // Le profil a pu passer en `closed_loop` après la poignée de
                    // main : un pair non prouvé ne reçoit ni ne demande plus rien.
                    if !authenticated {
                        if !matches!(msg, NetMsg::Ping | NetMsg::Pong)
                            && this.p2p_auth_required()
                        {
                            tracing::warn!(peer = %sa, "P2P: unauthenticated peer dropped (closed_loop)");
                            break;
                        }
                    }

                    match msg {
                        NetMsg::Ping => {
                            let mut allow = false;
                            if let Some(mut pe) = this.peers.get_mut(&sa) {
                                allow = pe.bucket.take(1);
                            }
                            if allow {
                                let _ = this.unicast(&sa, NetMsg::Pong).await;
                            }
                        }
                        NetMsg::Pong => {
                            if let Some((_, waiter)) = this.pong_waiters.remove(&sa) {
                                let _ = waiter.send(());
                            }
                        }
                        NetMsg::Block {
                            id,
                            parents,
                            payload_json,
                            nonce,
                            network_id,
                            protocol_version,
                            signer_pk_hex,
                            signature_hex,
                            metadata,
                        } => {
                            let wb = WireBlock {
                                id,
                                parents,
                                payload_json,
                                nonce,
                                network_id,
                                protocol_version,
                                signer_pk_hex,
                                signature_hex,
                                metadata: metadata.map(|b| *b),
                            };
                            this.process_incoming_blocks(vec![wb], sa).await;
                        }
                        NetMsg::Inv { ids } => {
                            tracing::debug!(peer = %sa, count = ids.len(), "recv Inv");
                            // Chaque id coûte une lecture `have_block_any` : au
                            // plus MAX_ANNOUNCED_IDS ids distincts par message
                            // (0.40.0 ; nos nœuds en annoncent ≤ 100).
                            let ids = bounded_unique_ids(ids, MAX_ANNOUNCED_IDS);
                            let mut to_fetch = Vec::with_capacity(ids.len());
                            for id in ids {
                                // Check all ledgers (multi-ledger aware)
                                if this.have_block_any(&id).await {
                                    continue;
                                }
                                // Check gossip cache - DISABLED: was causing premature filtering
                                // The inflight_fetch check below is sufficient to prevent spam
                                // if this.seen_inv_recently_and_mark(&id).await {
                                //     continue;
                                // }
                                tracing::trace!(id = %id.get(..8).unwrap_or(&id), "processing Inv ID");
                                if let Some(ts) = this.inflight_fetch.get(&id) {
                                    if ts.elapsed().as_millis() < crate::limits::INFLIGHT_TTL_MS {
                                        continue;
                                    }
                                }
                                if this.inflight_fetch.len() < this.max_inflight_requests {
                                    this.inflight_fetch.insert(id.clone(), Instant::now());
                                    to_fetch.push(id.clone());
                                    tracing::trace!(id = %id, peer = %sa, "requesting block from peer");
                                } else {
                                    break;
                                }
                            }
                            if !to_fetch.is_empty() {
                                // Send the GetBlock(s) request back to the peer
                                // that announced the Inv (`sa`), not via broadcast.
                                //
                                // Pre-fix this used `broadcast()`, which only fans
                                // out to INBOUND peers (see `broadcast.rs:81-87`).
                                // When the local node was an OUTBOUND peer
                                // relative to the announcer (e.g. a follower
                                // dialing a coordinator), the request went
                                // nowhere — so the announced blocks were never
                                // fetched and propagation silently stalled.
                                // Unicast back to `sa` is both more efficient
                                // (single send instead of fan-out) and direction-
                                // independent: the peer that has the data is
                                // exactly the peer that announced it.
                                let msg = if to_fetch.len() == 1 {
                                    NetMsg::GetBlock {
                                        id: to_fetch.into_iter().next().unwrap(),
                                    }
                                } else {
                                    NetMsg::GetBlocks { ids: to_fetch }
                                };
                                let _ = this.unicast(&sa, msg).await;
                            }
                        }
                        NetMsg::GetBlock { id } => {
                            // Search across all ledgers
                            if let Some(wb) = this.get_block_any(&id).await {
                                let _ =
                                    this.unicast(&sa, NetMsg::Blocks { blocks: vec![wb] }).await;
                            }
                        }
                        NetMsg::GetBlocks { ids } => {
                            tracing::debug!(peer = %sa, count = ids.len(), "recv GetBlocks");
                            let ids = bounded_unique_ids(ids, MAX_BLOCKS_BATCH);
                            let blocks = this.get_blocks_any(&ids).await;
                            if !blocks.is_empty() {
                                tracing::debug!(peer = %sa, count = blocks.len(), "sending blocks");
                                let _ = this.unicast(&sa, NetMsg::Blocks { blocks }).await;
                            } else {
                                tracing::debug!(requested = ids.len(), "GetBlocks returned empty");
                            }
                        }
                        NetMsg::Blocks { mut blocks } => {
                            if blocks.len() > MAX_BLOCKS_BATCH {
                                blocks.truncate(MAX_BLOCKS_BATCH);
                            }
                            this.process_incoming_blocks(blocks, sa).await;
                        }
                        NetMsg::GetTips { limit } => {
                            // Aggregate tips from all ledgers
                            let ids = this.all_tips(limit.min(MAX_TIPS_PER_REQUEST)).await;
                            tracing::debug!(count = ids.len(), "serving GetTips");
                            let _ = this.unicast(&sa, NetMsg::Tips { ids }).await;
                        }
                        NetMsg::Tips { ids } => {
                            // Même borne que `Inv` (0.40.0) : nos nœuds servent
                            // ≤ MAX_TIPS_PER_REQUEST tips par ledger.
                            let ids = bounded_unique_ids(ids, MAX_ANNOUNCED_IDS);
                            let mut to_fetch = Vec::new();
                            tracing::debug!(count = ids.len(), "processing Tips");
                            for id in ids {
                                // Check all ledgers
                                if this.have_block_any(&id).await {
                                    continue;
                                }
                                // BUG FIX: Don't check seen_inv for Tips!
                                // Tips are authoritative sync info. If we don't have the block and it's not inflight,
                                // we must fetch it, even if we saw an Inv recently (e.g. failed fetch).
                                // if this.seen_inv_recently_and_mark(&id).await { countinue; }
                                let in_inflight = this.inflight_fetch.contains_key(&id);
                                tracing::trace!(
                                    id = %id.get(..8).unwrap_or(&id),
                                    in_inflight,
                                    "tip not held locally"
                                );

                                if let Some(ts) = this.inflight_fetch.get(&id) {
                                    if ts.elapsed().as_millis() < crate::limits::INFLIGHT_TTL_MS {
                                        continue;
                                    }
                                }
                                if this.inflight_fetch.len() < this.max_inflight_requests {
                                    this.inflight_fetch.insert(id.clone(), Instant::now());
                                    to_fetch.push(id);
                                }
                            }
                            if !to_fetch.is_empty() {
                                tracing::debug!(
                                    count = to_fetch.len(),
                                    "sending GetBlocks for missing tips"
                                );
                                let _ =
                                    this.unicast(&sa, NetMsg::GetBlocks { ids: to_fetch }).await;
                            }
                        }
                        NetMsg::Hello { .. }
                        | NetMsg::HelloAck { .. }
                        | NetMsg::HelloAuth { .. } => {}
                    }
                    line.clear();
                } // end inner block
            } // end loop
            this.pong_waiters.remove(&sa);
            // Fin de la connexion : le pair quitte `peers` (sa file se ferme),
            // l'écriture vide ce qui reste puis s'arrête, et le créneau est rendu.
            this.peers.remove_if(&sa, |_, p| p.conn_id == conn_id);
            if !writer_done
                && tokio::time::timeout(Duration::from_millis(WRITER_DRAIN_TIMEOUT_MS), &mut writer)
                    .await
                    .is_err()
            {
                writer.abort();
            }
            drop(permit);
        });
    }
}

impl Server {
    /// Envoie la preuve de possession de notre clé de nœud sur le défi du pair,
    /// en désignant ce pair comme vérifieur.
    async fn send_hello_auth(self: &Arc<Self>, sa: &SocketAddr, peer_challenge: u64, peer_id: &str) {
        let msg =
            super::p2p_auth_message(&self.network_id, peer_challenge, &self.node_id, peer_id);
        match self.node_wallet.sign(&msg) {
            Ok(sig) => {
                let _ = self.unicast(sa, NetMsg::HelloAuth { sig }).await;
            }
            Err(e) => tracing::warn!(peer = %sa, "P2P: cannot sign HelloAuth: {e}"),
        }
    }

    /// La preuve `sig` du pair est-elle valide : signature par la clé qu'il a
    /// annoncée, sur NOTRE défi, et clé dans `allowed_node_keys` ?
    fn peer_proof_valid(&self, peer_node_id: Option<&str>, challenge: u64, sig: &str) -> bool {
        let Some(pk) = peer_node_id else {
            return false;
        };
        if !self.node_key_allowed(pk) {
            return false;
        }
        let msg = super::p2p_auth_message(&self.network_id, challenge, pk, &self.node_id);
        pms_core::validations::signature::verify_detached_signature(msg.as_bytes(), pk, sig)
            .is_ok()
    }

    /// Côté entrant : une fois la preuve du dialer vérifiée, lui renvoyer la
    /// nôtre s'il l'a demandée (au plus une fois par connexion).
    async fn reply_proof(
        self: &Arc<Self>,
        sa: &SocketAddr,
        is_inbound: bool,
        peer_node_id: &Option<String>,
        peer_challenge: Option<(u64, bool)>,
        proof_sent: &mut bool,
    ) {
        if let (true, false, Some(pk), Some((nonce, true))) =
            (is_inbound, *proof_sent, peer_node_id.as_deref(), peer_challenge)
        {
            self.send_hello_auth(sa, nonce, pk).await;
            *proof_sent = true;
        }
    }

    /// Accepte le pair : `HelloAck`, état « poignée de main faite » (il reçoit
    /// désormais les diffusions), puis demande ses tips.
    async fn complete_handshake(self: &Arc<Self>, sa: &SocketAddr, authenticated: bool) {
        if let Some(mut pe) = self.peers.get_mut(sa) {
            pe.handshaked = true;
            pe.authenticated |= authenticated;
        }
        let _ = self
            .unicast(
                sa,
                NetMsg::HelloAck {
                    ok: true,
                    reason: None,
                },
            )
            .await;
        let _ = self.unicast(sa, NetMsg::GetTips { limit: 64 }).await;
    }
}

/// `true` si l'écriture `io` vers le pair `sa` aboutit dans `deadline`. Une
/// erreur ou le délai dépassé (le pair ne lit plus, 0.40.0) termine la
/// connexion : l'appelant sort de sa boucle et le créneau est rendu.
async fn written_within(
    deadline: Duration,
    io: impl std::future::Future<Output = std::io::Result<()>>,
    sa: &std::net::SocketAddr,
) -> bool {
    match tokio::time::timeout(deadline, io).await {
        Ok(result) => result.is_ok(),
        Err(_) => {
            tracing::warn!(peer = %sa, "P2P peer stopped reading: write timed out, closing");
            false
        }
    }
}

/// Ids reçus d'un pair (`GetBlocks`, `Inv`, `Tips`), sans doublon et au plus
/// `cap` (0.38.0 B7e, 0.40.0) : un pair ne fait pas lire ni renvoyer plus que
/// la réception n'en accepte (`MAX_BLOCKS_BATCH`, `MAX_ANNOUNCED_IDS`), ni le
/// même id plusieurs fois.
fn bounded_unique_ids(ids: Vec<String>, cap: usize) -> Vec<String> {
    let mut seen = HashSet::with_capacity(ids.len().min(cap));
    // `contains` d'abord : seul un id nouveau est copié (au plus `cap`),
    // quelle que soit la longueur de la demande.
    ids.into_iter()
        .filter(|id| !seen.contains(id.as_str()) && seen.insert(id.clone()))
        .take(cap)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::bounded_unique_ids;

    #[test]
    fn get_blocks_ids_are_deduplicated_then_capped() {
        let ids: Vec<String> = ["a", "b", "a", "c", "b", "d"].map(String::from).to_vec();
        let out = bounded_unique_ids(ids, 3);
        println!("bounded_unique_ids([a,b,a,c,b,d], 3) = {out:?}");
        assert_eq!(out, vec!["a", "b", "c"]);
        assert!(bounded_unique_ids(Vec::new(), 3).is_empty());
    }
}
