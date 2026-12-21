//! Client P2P brut pour les tests : un message JSON par ligne, sans aucune
//! logique de nœud.
//!
//! Sert à jouer un pair (honnête ou non) message par message contre un vrai
//! `Server` P2P : poignée de main, preuve de clé (`HelloAuth`), demandes de
//! données. Partagé par `pms-server/tests/p2p_closed_loop.rs` et la matrice
//! `closed_loop_profile.rs`.

use anyhow::Result;
use pms_network::messages::NetMsg;
use pms_wallet::{SignerBackend, Wallet};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::{Duration, timeout};

enum Next {
    Msg(NetMsg),
    Closed,
    Silent,
}

/// Connexion P2P brute, après réception du `Hello` du serveur.
pub struct RawPeer {
    r: BufReader<Box<dyn AsyncRead + Unpin + Send>>,
    w: Box<dyn AsyncWrite + Unpin + Send>,
    /// Défi du serveur (nonce de son `Hello`).
    pub server_nonce: u64,
    /// Clé de nœud annoncée par le serveur.
    pub server_node_id: String,
}

impl RawPeer {
    /// Se connecte à `addr` et lit le `Hello` du serveur (≤ 1 s).
    pub async fn connect(addr: &str) -> Result<Self> {
        let (r, w) = TcpStream::connect(addr).await?.into_split();
        Self::start(Box::new(r), Box::new(w)).await
    }

    /// Comme [`Self::connect`], en TLS vers `addr` (nom `localhost`), avec
    /// `root` pour seule racine de confiance (cf. [`crate::self_signed_tls`]).
    /// Échoue si le serveur ferme avant ou pendant la poignée de main TLS.
    pub async fn connect_tls(
        addr: &str,
        root: rustls::pki_types::CertificateDer<'static>,
    ) -> Result<Self> {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(root)?;
        let cfg = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(cfg));
        let tcp = TcpStream::connect(addr).await?;
        let name = rustls::pki_types::ServerName::try_from("localhost")?.to_owned();
        let tls = timeout(Duration::from_secs(3), connector.connect(name, tcp)).await??;
        let (r, w) = tokio::io::split(tls);
        Self::start(Box::new(r), Box::new(w)).await
    }

    async fn start(
        r: Box<dyn AsyncRead + Unpin + Send>,
        w: Box<dyn AsyncWrite + Unpin + Send>,
    ) -> Result<Self> {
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

    /// Envoie `m` (une ligne JSON). Les erreurs d'écriture sont ignorées : un
    /// serveur qui a fermé se voit au prochain [`Self::drain`].
    pub async fn send(&mut self, m: &NetMsg) {
        let line = serde_json::to_string(m).expect("NetMsg serializes") + "\n";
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

    /// Ferme le sens d'écriture (FIN) en gardant la lecture ouverte : le
    /// serveur voit une fin de flux, la socket reste ouverte de notre côté.
    pub async fn half_close(&mut self) {
        let _ = self.w.shutdown().await;
    }

    /// Tout ce que le serveur envoie pendant `ms`, et s'il a fermé.
    pub async fn drain(&mut self, ms: u64) -> (Vec<NetMsg>, bool) {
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

    /// Preuve de possession de `prover` pour CE serveur : sa signature sur
    /// `p2p_auth_message(network_id, défi du serveur, prover, serveur)`.
    pub fn proof(&self, prover: &Wallet, network_id: &str) -> String {
        prover
            .sign(&pms_server::server::p2p_auth_message(
                network_id,
                self.server_nonce,
                &prover.public_key_hex,
                &self.server_node_id,
            ))
            .expect("sign p2p proof")
    }
}

/// `Hello` d'un pair qui demande la preuve mutuelle (`wants_auth`).
pub fn peer_hello(node_id: &str, nonce: u64) -> NetMsg {
    NetMsg::Hello {
        proto: 1,
        node_id: node_id.to_string(),
        nonce,
        ping_ms: 1_000,
        wants_auth: true,
    }
}
