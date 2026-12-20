//! Bornes du listener P2P (0.38.0 B7e, F7 de `docs/SECURITY_B7.md`).
//!
//! Un VRAI nœud (`Server::run`, listener TCP ou TLS, `CoreAdapter` sur RocksDB)
//! face à des clients bruts (`RawPeer`) qui jouent le pair abusif :
//! - `max_connections` est un créneau tenu toute la vie de la connexion, en TCP
//!   comme en TLS, rendu quand le pair part (y compris s'il ne ferme que son
//!   sens d'écriture) ;
//! - le listener TLS applique `strict_whitelist` avant la poignée de main TLS,
//!   et cette poignée de main est bornée dans le temps ;
//! - `GetBlocks` sert au plus 512 blocs, sans doublon ; `GetTips` au plus 128
//!   tips par ledger.
//!
//! Run : `cargo test -p pms-server --test p2p_limits -- --nocapture --test-threads=2`

use std::sync::Arc;

use anyhow::Result;
use pms_config::P2pConfig;
use pms_interface::NetDagAdapter;
use pms_network::messages::NetMsg;
use pms_server::Server;
use pms_storage::DagStorage;
use pms_storage::rocks_store::store::RocksStore;
use pms_testkit::{
    NodeExtras, RawPeer, TestCoordinator, ephemeral_addr, peer_hello, self_signed_tls,
    spawn_node_rocks_with_extras, wait_for_listen,
};
use pms_wallet::{SignerBackend, Wallet};
use rustls::pki_types::CertificateDer;
use tokio::time::{Duration, Instant, sleep};

struct Node {
    addr: String,
    server: Arc<Server>,
    adapter: Arc<dyn NetDagAdapter>,
    store: Arc<RocksStore>,
    coord: TestCoordinator,
    /// Racine de confiance du listener TLS (`None` = TCP en clair).
    root: Option<CertificateDer<'static>>,
    _dir: tempfile::TempDir,
}

/// Un nœud P2P réel. `tls` : listener TLS à certificat auto-signé.
async fn node(tag: &str, p2p: P2pConfig, tls: bool, single_writer: bool, tip_limit: usize) -> Result<Node> {
    let coord = TestCoordinator::new();
    let dir = tempfile::tempdir()?;
    let (tls_cfg, root) = if tls {
        let (cfg, root) = self_signed_tls(dir.path())?;
        (Some(cfg), Some(root))
    } else {
        (None, None)
    };
    let db = dir.path().join(tag);
    let addr = ephemeral_addr();
    let (store, _dag, adapter, server, _jh) = spawn_node_rocks_with_extras(
        &db.to_string_lossy(),
        &format!("pms:test:{tag}"),
        &addr,
        &ephemeral_addr(),
        tip_limit,
        None,
        Some([0x5A; 32]),
        Some(coord.public_key.clone()),
        false,
        Some(p2p),
        NodeExtras {
            tls: tls_cfg,
            single_writer: Some(single_writer),
        },
    )
    .await?;
    wait_for_listen(&addr, 3_000).await?;
    // `wait_for_listen` a ouvert puis fermé une connexion : on attend que son
    // créneau soit rendu avant de compter les créneaux dans les tests.
    sleep(Duration::from_millis(300)).await;
    println!("[{tag}] listening on {addr} tls={tls} single_writer={single_writer}");
    Ok(Node {
        addr,
        server,
        adapter,
        store,
        coord,
        root,
        _dir: dir,
    })
}

fn p2p(max_connections: usize) -> P2pConfig {
    P2pConfig {
        max_connections,
        ..P2pConfig::default()
    }
}

impl Node {
    async fn connect(&self) -> Result<RawPeer> {
        match &self.root {
            Some(root) => RawPeer::connect_tls(&self.addr, root.clone()).await,
            None => RawPeer::connect(&self.addr).await,
        }
    }

    /// Une connexion est-elle admise (le serveur envoie son `Hello`) dans les
    /// `ms` millisecondes ? Réessaie toutes les 100 ms.
    async fn admitted_within(&self, ms: u64) -> Option<(RawPeer, u128)> {
        let start = Instant::now();
        loop {
            if let Ok(c) = self.connect().await {
                return Some((c, start.elapsed().as_millis()));
            }
            if start.elapsed() > Duration::from_millis(ms) {
                return None;
            }
            sleep(Duration::from_millis(100)).await;
        }
    }
}

/// Pair qui termine la poignée de main (profil ouvert : le `Hello` suffit).
async fn handshaked(n: &Node, seed: u8) -> Result<RawPeer> {
    let me = Wallet::from_seed(&[seed; 32], None).unwrap();
    let mut c = n.connect().await?;
    c.send(&peer_hello(&me.public_key_hex, 1)).await;
    let (msgs, closed) = c.drain(500).await;
    assert!(!closed, "handshake must keep the connection open");
    assert!(
        msgs.iter().any(|m| matches!(m, NetMsg::HelloAck { ok: true, .. })),
        "handshake accepted, got {msgs:?}"
    );
    Ok(c)
}

/// « admitted », ou l'erreur de connexion, pour les traces.
fn outcome<T>(r: &Result<T>) -> Result<&'static str, String> {
    r.as_ref().map(|_| "admitted").map_err(|e| e.to_string())
}

/// Tailles des réponses `Tips` reçues dans les `ms` millisecondes.
async fn tips_sizes(c: &mut RawPeer, ms: u64) -> Vec<usize> {
    let (msgs, _) = c.drain(ms).await;
    msgs.iter()
        .filter_map(|m| match m {
            NetMsg::Tips { ids } => Some(ids.len()),
            _ => None,
        })
        .collect()
}

/// Les blocs d'une réponse `Blocks` reçue dans les `ms` millisecondes.
async fn blocks_reply(c: &mut RawPeer, ms: u64) -> Vec<String> {
    let (msgs, _) = c.drain(ms).await;
    msgs.into_iter()
        .filter_map(|m| match m {
            NetMsg::Blocks { blocks } => Some(blocks.into_iter().map(|b| b.id)),
            _ => None,
        })
        .flatten()
        .collect()
}

/// TCP en clair : la 3e connexion est refusée quand `max_connections = 2`, et
/// le créneau revient quand un pair part.
#[tokio::test]
async fn plain_tcp_slot_is_held_for_the_connection_life() -> Result<()> {
    let n = node("tcp-slots", p2p(2), false, true, 256).await?;
    let c1 = n.connect().await?;
    let _c2 = n.connect().await?;
    let third = n.connect().await;
    println!("max_connections=2 · c1, c2 admitted · c3 → {:?}", outcome(&third));
    assert!(third.is_err(), "a third connection must be refused while two are open");

    drop(c1);
    let back = n.admitted_within(2_000).await;
    println!("after c1 left → new connection admitted after {:?} ms", back.as_ref().map(|(_, ms)| *ms));
    assert!(back.is_some(), "the slot of a departed peer is given back");
    Ok(())
}

/// Un pair qui ne ferme que son sens d'écriture (FIN) n'est plus un pair :
/// il quitte la table des pairs et son créneau revient, sans attendre.
#[tokio::test]
async fn half_closed_peer_leaves_and_gives_its_slot_back() -> Result<()> {
    let n = node("tcp-halfclose", p2p(1), false, true, 256).await?;
    // Le sondage de `wait_for_listen` (connexion fermée) a rendu le seul créneau.
    let mut c1 = n
        .connect()
        .await
        .expect("a closed connection (the wait_for_listen probe) gave its only slot back");
    let before = n.server.get_p2p_peers();
    println!("peers with c1 connected: {before:?}");
    assert_eq!(before.len(), 1, "c1 is the only peer");
    assert!(n.connect().await.is_err(), "max_connections=1: a second connection is refused");

    c1.half_close().await;
    let (_, closed) = c1.drain(1_000).await;
    let after = n.server.get_p2p_peers();
    println!("after c1 half-closed → server closed c1: {closed} · peers: {after:?}");
    assert!(closed, "the server closes its side once the peer stopped sending");
    assert!(after.is_empty(), "the half-closed peer left the peer table");

    let back = n.admitted_within(1_000).await;
    println!("new connection admitted after {:?} ms", back.as_ref().map(|(_, ms)| *ms));
    assert!(back.is_some(), "the slot came back within the drain delay");
    Ok(())
}

/// TLS : la liste blanche est appliquée avant la poignée de main TLS ; une IP
/// listée passe (témoin).
#[tokio::test]
async fn tls_listener_applies_the_whitelist() -> Result<()> {
    let closed_list = P2pConfig {
        strict_whitelist: true,
        allowed_peer_ips: vec!["10.255.255.1".into()],
        ..P2pConfig::default()
    };
    let n = node("tls-wl-deny", closed_list, true, true, 256).await?;
    let refused = n.connect().await;
    println!("127.0.0.1 not listed → {:?}", outcome(&refused));
    assert!(refused.is_err(), "an unlisted IP gets no TLS session and no Hello");
    assert!(n.server.get_p2p_peers().is_empty(), "no peer was registered");

    let open_list = P2pConfig {
        strict_whitelist: true,
        allowed_peer_ips: vec!["127.0.0.1".into()],
        ..P2pConfig::default()
    };
    let ok = node("tls-wl-allow", open_list, true, true, 256).await?;
    let c = ok.connect().await;
    println!("127.0.0.1 listed → {:?} (server node id {:?})", outcome(&c), c.as_ref().map(|c| c.server_node_id[..16].to_string()).ok());
    assert!(c.is_ok(), "a listed IP gets the TLS session and the server's Hello");
    Ok(())
}

/// TLS : le créneau est tenu tant que la connexion vit (avant B7e il était
/// rendu dès les tâches du pair lancées), puis rendu à son départ.
#[tokio::test]
async fn tls_slot_is_held_for_the_connection_life() -> Result<()> {
    let n = node("tls-slots", p2p(1), true, true, 256).await?;
    let c1 = n.connect().await?;
    sleep(Duration::from_millis(300)).await;
    let second = n.connect().await;
    println!("max_connections=1 · c1 admitted over TLS · c2 → {:?}", outcome(&second));
    assert!(second.is_err(), "a second TLS connection must be refused while c1 is open");

    drop(c1);
    let back = n.admitted_within(2_000).await;
    println!("after c1 left → TLS connection admitted after {:?} ms", back.as_ref().map(|(_, ms)| *ms));
    assert!(back.is_some(), "the slot of a departed TLS peer is given back");
    Ok(())
}

/// TLS : une socket muette (aucun ClientHello) ne garde pas un créneau plus
/// que le délai de poignée de main (5 s).
#[tokio::test]
async fn tls_handshake_is_bounded_in_time() -> Result<()> {
    let n = node("tls-slow", p2p(1), true, true, 256).await?;
    let mute = tokio::net::TcpStream::connect(&n.addr).await?;
    sleep(Duration::from_millis(200)).await;
    let blocked = n.connect().await;
    println!("mute socket holds the only slot · TLS client → {:?}", outcome(&blocked));
    assert!(blocked.is_err(), "the mute socket holds the only slot");

    let back = n.admitted_within(8_000).await;
    let ms = back.as_ref().map(|(_, ms)| *ms);
    println!("mute socket still open on our side · TLS client admitted after {ms:?} ms");
    assert!(back.is_some(), "the handshake delay frees the slot of a mute socket");
    drop(mute);
    Ok(())
}

/// `GetBlocks` : au plus 512 blocs, et un id répété n'est servi qu'une fois.
#[tokio::test]
async fn get_blocks_is_capped_and_deduplicated() -> Result<()> {
    let n = node("getblocks", p2p(8), false, true, 256).await?;
    let settings = pms_config::load_config()?;
    let meta = pms_wire::WireMeta {
        network_id: settings.network.network_id.clone(),
        protocol_version: settings.network.protocol_version.max(1),
    };
    // 600 blocs distincts (chaîne de milestones du Coordinator).
    let mut parent = n.adapter.top_tips(1).await?;
    let genesis = parent[0].clone();
    let mut ids = Vec::new();
    for _ in 0..600 {
        let wb = n.coord.forge_milestone(parent.clone(), &meta, vec![], false);
        let put = n.adapter.persist_block(&wb).await?;
        if ids.is_empty() {
            println!("first milestone → {put:?}");
        }
        assert!(matches!(put, pms_storage::PutResult::Inserted), "fixture block inserted: {put:?}");
        parent = vec![wb.id.clone()];
        ids.push(wb.id);
    }
    // La persistance de fond écrit les derniers blocs juste après.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut readable = n.adapter.get_blocks_by_ids(&ids).await?.len();
    while readable < ids.len() && Instant::now() < deadline {
        sleep(Duration::from_millis(50)).await;
        readable = n.adapter.get_blocks_by_ids(&ids).await?.len();
    }
    println!("persisted {} distinct blocks · {readable} readable by id from the node", ids.len());
    assert_eq!(readable, 600, "the fixture blocks are stored");

    let mut c = handshaked(&n, 0x61).await?;
    c.send(&NetMsg::GetBlocks { ids: ids.clone() }).await;
    let served = blocks_reply(&mut c, 2_000).await;
    println!("GetBlocks(600 distinct ids) → {} blocks served (first = request's first: {})", served.len(), served.first() == ids.first());
    assert_eq!(served.len(), 512, "at most MAX_BLOCKS_BATCH blocks per request");
    assert_eq!(served[..], ids[..512], "the first 512 requested ids, in order");

    c.send(&NetMsg::GetBlocks { ids: vec![genesis.clone(); 600] }).await;
    let dup = blocks_reply(&mut c, 2_000).await;
    println!("GetBlocks(600 × genesis) → {} block(s) served", dup.len());
    assert_eq!(dup, vec![genesis], "a repeated id is served once");
    Ok(())
}

/// `GetTips { limit }` : au plus 128 tips, quel que soit `limit`.
#[tokio::test]
async fn get_tips_is_capped() -> Result<()> {
    // Multi-writer : le store sert ses tips (en single-writer, un seul tip).
    let n = node("gettips", p2p(8), false, false, 1_000).await?;
    for i in 0..300u32 {
        n.store.add_tip(&format!("{i:064x}")).await?;
    }
    let mut c = handshaked(&n, 0x62).await?;
    c.send(&NetMsg::GetTips { limit: 1_000_000 }).await;
    let tips = tips_sizes(&mut c, 1_500).await;
    println!("300 tips in store · GetTips(limit=1_000_000) → Tips sizes {tips:?}");
    assert_eq!(tips.last().copied(), Some(128), "at most MAX_TIPS_PER_REQUEST tips");

    c.send(&NetMsg::GetTips { limit: 5 }).await;
    let small = tips_sizes(&mut c, 1_500).await;
    println!("GetTips(limit=5) → Tips sizes {small:?}");
    assert_eq!(small.last().copied(), Some(5), "a smaller limit is honoured");
    Ok(())
}
