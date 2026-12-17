//! P2P sous le profil `closed_loop` (0.35.0 phase A5b).
//!
//! Un VRAI serveur P2P (`Server::run`, listener TCP, `CoreAdapter` sur RocksDB)
//! entre en `closed_loop` par un `ConfigUpdate` brut signé par le Coordinator
//! (resserrage admis au consensus). Des clients TCP bruts jouent l'attaquant ou
//! un nœud honnête, message par message, sur le protocole réel (JSON ligne).
//!
//! Run : `cargo test -p pms-server --test p2p_closed_loop -- --nocapture --test-threads=1`

use std::sync::Arc;

use anyhow::Result;
use pms_config::{ConfigUpdate, LaunchProfile, P2pConfig};
use pms_interface::NetDagAdapter;
use pms_network::messages::NetMsg;
use pms_server::Server;
use pms_server::server::p2p_auth_message;
use pms_testkit::{TestCoordinator, ephemeral_addr, spawn_node_rocks_with_p2p, wait_for_listen};
use pms_wallet::{SignerBackend, Wallet};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::time::{Duration, timeout};

struct Node {
    addr: String,
    server: Arc<Server>,
    adapter: Arc<dyn NetDagAdapter>,
    network_id: String,
    _dir: tempfile::TempDir,
}

/// Un nœud P2P réel ; `closed` le fait entrer en `closed_loop` par un bloc
/// brut du Coordinator ; `allowed` = ses `allowed_node_keys`.
async fn node(tag: &str, seed: u8, closed: bool, allowed: Vec<String>) -> Result<Node> {
    let coord = TestCoordinator::new();
    let dir = tempfile::tempdir()?;
    let db = dir.path().join(tag);
    let addr = ephemeral_addr();
    let p2p = P2pConfig {
        allowed_node_keys: allowed,
        ..P2pConfig::default()
    };
    let (_store, _dag, adapter, server, _jh) = spawn_node_rocks_with_p2p(
        &db.to_string_lossy(),
        &format!("pms:test:{tag}"),
        &addr,
        &ephemeral_addr(),
        256,
        None,
        Some([seed; 32]),
        Some(coord.public_key.clone()),
        false,
        Some(p2p),
    )
    .await?;
    let settings = pms_config::load_config()?;
    let network_id = settings.network.network_id.clone();
    if closed {
        let meta = pms_wire::WireMeta {
            network_id: network_id.clone(),
            protocol_version: settings.network.protocol_version.max(1),
        };
        let parents = adapter.top_tips(2).await?;
        let wb = coord.forge_config_update(
            parents,
            &meta,
            ConfigUpdate::SetLaunchProfile {
                profile: LaunchProfile::ClosedLoop,
                genesis_supply: None,
            },
        );
        let res = adapter.persist_block(&wb).await;
        println!("[{tag}] raw SetLaunchProfile(closed_loop) → {res:?}");
        res?;
    }
    println!(
        "[{tag}] node_id={}… closed_loop_status={:?}",
        &server.node_identity_wallet().public_key_hex[..16],
        adapter.closed_loop_status()
    );
    wait_for_listen(&addr, 2_000).await?;
    Ok(Node {
        addr,
        server,
        adapter,
        network_id,
        _dir: dir,
    })
}

enum Next {
    Msg(NetMsg),
    Closed,
    Silent,
}

struct Client {
    r: BufReader<OwnedReadHalf>,
    w: OwnedWriteHalf,
    /// Défi du serveur (nonce de son Hello) et sa clé annoncée.
    server_nonce: u64,
    server_node_id: String,
}

impl Client {
    async fn connect(addr: &str) -> Result<Self> {
        let (r, w) = TcpStream::connect(addr).await?.into_split();
        let mut c = Self {
            r: BufReader::new(r),
            w,
            server_nonce: 0,
            server_node_id: String::new(),
        };
        match c.next(1_000).await {
            Next::Msg(NetMsg::Hello { nonce, node_id, .. }) => {
                c.server_nonce = nonce;
                c.server_node_id = node_id;
            }
            _ => anyhow::bail!("expected the server's Hello"),
        }
        Ok(c)
    }

    async fn send(&mut self, m: &NetMsg) {
        let line = serde_json::to_string(m).unwrap() + "\n";
        let _ = self.w.write_all(line.as_bytes()).await;
        let _ = self.w.flush().await;
    }

    async fn next(&mut self, ms: u64) -> Next {
        let mut line = String::new();
        match timeout(Duration::from_millis(ms), self.r.read_line(&mut line)).await {
            Err(_) => Next::Silent,
            Ok(Ok(0)) | Ok(Err(_)) => Next::Closed,
            Ok(Ok(_)) => match serde_json::from_str(&line) {
                Ok(m) => Next::Msg(m),
                Err(_) => Next::Closed,
            },
        }
    }

    /// Tout ce que le serveur envoie pendant `ms`, et s'il a fermé.
    async fn drain(&mut self, ms: u64) -> (Vec<NetMsg>, bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_millis(ms);
        let mut got = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                return (got, false);
            }
            match self.next(left.as_millis() as u64).await {
                Next::Msg(m) => got.push(m),
                Next::Closed => return (got, true),
                Next::Silent => return (got, false),
            }
        }
    }
}

fn hello(node_id: &str, nonce: u64) -> NetMsg {
    NetMsg::Hello {
        proto: 1,
        node_id: node_id.to_string(),
        nonce,
        ping_ms: 1_000,
        wants_auth: true,
    }
}

fn names(msgs: &[NetMsg]) -> Vec<String> {
    msgs.iter()
        .map(|m| match m {
            NetMsg::HelloAck { ok, reason } => format!("HelloAck(ok={ok}, {reason:?})"),
            NetMsg::HelloAuth { .. } => "HelloAuth".into(),
            NetMsg::Tips { ids } => format!("Tips({})", ids.len()),
            NetMsg::Inv { ids } => format!("Inv({ids:?})"),
            NetMsg::GetTips { .. } => "GetTips".into(),
            other => format!("{other:?}").chars().take(40).collect(),
        })
        .collect()
}

fn got_data(msgs: &[NetMsg]) -> bool {
    msgs.iter()
        .any(|m| matches!(m, NetMsg::Tips { .. } | NetMsg::Blocks { .. } | NetMsg::Inv { .. }))
}

/// Sous `closed_loop`, une clé hors `allowed_node_keys` est refusée dès le Hello.
#[tokio::test]
async fn unlisted_node_key_is_refused() -> Result<()> {
    let honest = Wallet::from_seed(&[0x11; 32], None).unwrap();
    let a = node("unlisted", 0xA1, true, vec![honest.public_key_hex.clone()]).await?;
    let stranger = Wallet::from_seed(&[0x22; 32], None).unwrap();
    let mut c = Client::connect(&a.addr).await?;
    c.send(&hello(&stranger.public_key_hex, 7)).await;
    c.send(&NetMsg::GetTips { limit: 5 }).await;
    let (msgs, closed) = c.drain(2_500).await;
    println!("stranger's Hello → {:?} closed={closed}", names(&msgs));
    assert!(closed, "the connection is closed");
    assert!(msgs.iter().any(|m| matches!(m,
        NetMsg::HelloAck { ok: false, reason: Some(r) } if r == "node key not allowed")));
    assert!(!got_data(&msgs), "no tips, no blocks");
    Ok(())
}

/// Annoncer la clé d'un nœud autorisé sans la détenir ne donne rien : la
/// preuve signée par une autre clé est rejetée, et une demande de données
/// avant la poignée de main ferme la connexion.
#[tokio::test]
async fn impersonating_an_allowed_key_gets_nothing() -> Result<()> {
    let honest = Wallet::from_seed(&[0x11; 32], None).unwrap();
    let a = node("impersonate", 0xA2, true, vec![honest.public_key_hex.clone()]).await?;
    let forger = Wallet::from_seed(&[0x33; 32], None).unwrap();
    let mut c = Client::connect(&a.addr).await?;
    c.send(&hello(&honest.public_key_hex, 9)).await;
    let forged = forger
        .sign(&p2p_auth_message(
            &a.network_id,
            c.server_nonce,
            &honest.public_key_hex,
            &c.server_node_id,
        ))
        .unwrap();
    c.send(&NetMsg::HelloAuth { sig: forged }).await;
    c.send(&NetMsg::GetTips { limit: 5 }).await;
    let (msgs, closed) = c.drain(2_500).await;
    println!("claims the honest key, forged proof → {:?} closed={closed}", names(&msgs));
    assert!(closed);
    assert!(!msgs.iter().any(|m| matches!(m, NetMsg::HelloAck { ok: true, .. })), "never accepted");
    assert!(!got_data(&msgs));
    Ok(())
}

/// Le raccourci historique (envoyer `HelloAck{ok:true}` sans Hello) ne fait
/// plus entrer sous `closed_loop`.
#[tokio::test]
async fn helloack_shortcut_no_longer_opens_the_door() -> Result<()> {
    let a = node("shortcut", 0xA3, true, vec![]).await?;
    let mut c = Client::connect(&a.addr).await?;
    c.send(&NetMsg::HelloAck { ok: true, reason: None }).await;
    c.send(&NetMsg::GetTips { limit: 5 }).await;
    let (msgs, closed) = c.drain(2_500).await;
    println!("HelloAck shortcut + GetTips → {:?} closed={closed}", names(&msgs));
    assert!(closed);
    assert!(!got_data(&msgs));
    Ok(())
}

/// Une socket qui ne dit rien ne reçoit aucune diffusion, et elle est fermée
/// au délai de poignée de main (avant : diffusions reçues jusqu'à 60 s).
#[tokio::test]
async fn a_silent_socket_receives_no_broadcast() -> Result<()> {
    let a = node("silent", 0xA4, true, vec![]).await?;
    let mut c = Client::connect(&a.addr).await?;
    a.server
        .broadcast(&NetMsg::Inv { ids: vec!["probe-silent".into()] })
        .await?;
    let (msgs, closed) = c.drain(3_000).await;
    println!("silent socket, server broadcasts Inv → {:?} closed={closed}", names(&msgs));
    assert!(!got_data(&msgs), "nothing broadcast before the handshake");
    assert!(closed, "closed at the handshake deadline");
    Ok(())
}

/// Un nœud autorisé prouve sa clé : le dialer (ici le client) prouve le
/// premier, puis le serveur prouve la sienne — preuve mutuelle vérifiée —,
/// accepte la poignée de main, sert ses tips et diffuse.
#[tokio::test]
async fn an_allowed_node_proves_its_key_and_syncs() -> Result<()> {
    let honest = Wallet::from_seed(&[0x11; 32], None).unwrap();
    let a = node("honest", 0xA5, true, vec![honest.public_key_hex.to_uppercase()]).await?;
    assert!(a.adapter.closed_loop_status()?, "the node is under closed_loop");
    let mut c = Client::connect(&a.addr).await?;
    let my_nonce = 0x5eed_u64;
    c.send(&hello(&honest.public_key_hex, my_nonce)).await;
    let (early, _) = c.drain(400).await;
    println!("after our Hello, before our proof → {:?}", names(&early));
    assert!(early.is_empty(), "the inbound side signs nothing before the dialer proves");

    let proof = honest
        .sign(&p2p_auth_message(
            &a.network_id,
            c.server_nonce,
            &honest.public_key_hex,
            &c.server_node_id,
        ))
        .unwrap();
    c.send(&NetMsg::HelloAuth { sig: proof }).await;
    c.send(&NetMsg::GetTips { limit: 5 }).await;
    let (msgs, closed) = c.drain(1_500).await;
    println!("valid proof + GetTips → {:?} closed={closed}", names(&msgs));
    assert!(!closed);
    let server_proof = msgs.iter().find_map(|m| match m {
        NetMsg::HelloAuth { sig } => Some(sig.clone()),
        _ => None,
    });
    let server_msg = p2p_auth_message(
        &a.network_id,
        my_nonce,
        &c.server_node_id,
        &honest.public_key_hex,
    );
    let mutual = pms_core::validations::signature::verify_detached_signature(
        server_msg.as_bytes(),
        &c.server_node_id,
        server_proof.as_deref().unwrap_or(""),
    );
    println!("server's HelloAuth (our challenge, us as verifier) → {mutual:?}");
    assert!(mutual.is_ok(), "the server holds the key it announced");
    assert!(msgs.iter().any(|m| matches!(m, NetMsg::HelloAck { ok: true, .. })));
    let tips = msgs.iter().find_map(|m| match m {
        NetMsg::Tips { ids } => Some(ids.len()),
        _ => None,
    });
    assert!(tips.is_some_and(|n| n >= 1), "tips are served: {tips:?}");

    a.server
        .broadcast(&NetMsg::Inv { ids: vec!["probe-honest".into()] })
        .await?;
    let (msgs, _) = c.drain(1_000).await;
    println!("after the handshake, server broadcasts → {:?}", names(&msgs));
    assert!(msgs.iter().any(|m| matches!(m, NetMsg::Inv { ids } if ids == &vec!["probe-honest".to_string()])));
    Ok(())
}

/// Attaque par relais (revue de A5b) : un attaquant connecté à la victime V
/// voudrait faire signer le défi de V par un nœud autorisé X.
/// 1. X ne signe rien pour un pair entrant qui ne s'est pas prouvé : il n'y a
///    pas d'oracle.
/// 2. Une preuve faite pour X (X vérifieur) ne vaut rien auprès de V.
#[tokio::test]
async fn a_relayed_proof_is_useless() -> Result<()> {
    let honest = Wallet::from_seed(&[0x11; 32], None).unwrap();
    let x_id = Wallet::from_seed(&[0xB2; 32], None).unwrap().public_key_hex;
    let x = node("relay-x", 0xB2, true, vec![honest.public_key_hex.clone()]).await?;
    let v = node(
        "relay-v",
        0xB1,
        true,
        vec![x_id.clone(), honest.public_key_hex.clone()],
    )
    .await?;
    let mut to_v = Client::connect(&v.addr).await?;
    let victim_challenge = to_v.server_nonce;

    // 1. On présente à X le défi de V en se disant `honest` : X attend notre
    //    preuve et ne signe rien.
    let mut to_x = Client::connect(&x.addr).await?;
    to_x.send(&hello(&honest.public_key_hex, victim_challenge)).await;
    let (msgs, _) = to_x.drain(1_000).await;
    println!("attacker → X with V's challenge → {:?}", names(&msgs));
    assert!(
        !msgs.iter().any(|m| matches!(m, NetMsg::HelloAuth { .. })),
        "X is not a signing oracle"
    );

    // 2. Même une VRAIE preuve de `honest`, faite pour X, échoue auprès de V.
    let for_x = honest
        .sign(&p2p_auth_message(
            &v.network_id,
            victim_challenge,
            &honest.public_key_hex,
            &x_id,
        ))
        .unwrap();
    to_v.send(&hello(&honest.public_key_hex, 3)).await;
    to_v.send(&NetMsg::HelloAuth { sig: for_x }).await;
    to_v.send(&NetMsg::GetTips { limit: 5 }).await;
    let (msgs, closed) = to_v.drain(2_500).await;
    println!("proof made for X, replayed to V → {:?} closed={closed}", names(&msgs));
    assert!(closed);
    assert!(!msgs.iter().any(|m| matches!(m, NetMsg::HelloAck { ok: true, .. })));
    assert!(!got_data(&msgs));
    Ok(())
}

/// Sous `closed_loop`, une liste vide refuse tout pair (fail-closed) ; en
/// profil `open`, la poignée de main historique (sans preuve) marche toujours.
#[tokio::test]
async fn empty_list_refuses_all_and_open_profile_is_unchanged() -> Result<()> {
    let honest = Wallet::from_seed(&[0x11; 32], None).unwrap();
    let closed = node("empty", 0xA6, true, vec![]).await?;
    let mut c = Client::connect(&closed.addr).await?;
    c.send(&hello(&honest.public_key_hex, 1)).await;
    let (msgs, was_closed) = c.drain(2_500).await;
    println!("closed_loop + empty allowed_node_keys → {:?} closed={was_closed}", names(&msgs));
    assert!(was_closed);
    assert!(msgs.iter().any(|m| matches!(m, NetMsg::HelloAck { ok: false, .. })));

    let open = node("open", 0xA7, false, vec![]).await?;
    assert!(!open.adapter.closed_loop_status()?);
    let (r, mut w) = TcpStream::connect(&open.addr).await?.into_split();
    let mut br = BufReader::new(r);
    let legacy = pms_utils::do_handshake(&mut br, &mut w).await;
    println!("open profile, legacy handshake (no wants_auth, no proof) → {legacy:?}");
    assert!(legacy.is_ok());
    Ok(())
}

/// Deux VRAIS serveurs sous `closed_loop` : B compose vers A
/// (`connect_to_peer`, chemin sortant réel). Autorisés l'un chez l'autre, ils
/// restent connectés au-delà du délai de poignée de main ; un troisième, C,
/// absent de la liste de A, est déconnecté.
#[tokio::test]
async fn two_real_nodes_authenticate_each_other() -> Result<()> {
    let a_id = Wallet::from_seed(&[0xC1; 32], None).unwrap().public_key_hex;
    let b_id = Wallet::from_seed(&[0xC2; 32], None).unwrap().public_key_hex;
    let a = node("real-a", 0xC1, true, vec![b_id.clone()]).await?;
    let b = node("real-b", 0xC2, true, vec![a_id.clone()]).await?;
    let c = node("real-c", 0xC3, true, vec![a_id.clone()]).await?;
    // Le statut `closed_loop` est relu au plus une fois par seconde côté P2P
    // (`AUTH_STATUS_TTL`) : on laisse passer ce délai après l'entrée en boucle.
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    let _ = b.server.clone().connect_to_peer(a.addr.clone(), None).await;
    let _ = c.server.clone().connect_to_peer(a.addr.clone(), None).await;
    tokio::time::sleep(Duration::from_millis(2_500)).await;
    // Chaque nœud de test ouvre aussi d'autres sockets ; on regarde la
    // connexion SORTANTE vers A, clé de la table des pairs de B et de C.
    let b_to_a = b.server.get_p2p_peers().contains(&a.addr);
    let c_to_a = c.server.get_p2p_peers().contains(&a.addr);
    println!(
        "after 2.5 s: B→A alive={b_to_a} (B peers {:?}) ; C→A alive={c_to_a} (C peers {:?})",
        b.server.get_p2p_peers(),
        c.server.get_p2p_peers()
    );
    assert!(b_to_a, "B (in A's list, proves its key) stays connected to A");
    assert!(!c_to_a, "C (not in A's list) was dropped by A");
    Ok(())
}
