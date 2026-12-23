use aes_gcm::aead::OsRng;
use pms_types_payload::{EncryptedPayload, PayloadEnvelope, PlainPayload};
use pms_types_transaction::{TxInput, TxOutput};
use x25519_dalek::{PublicKey as XPublic, StaticSecret as XSecret};

#[test]
fn mvp_encrypt_decrypt_confidential_type_only() {
    // 1) Génère la paire X25519
    let sk = XSecret::random_from_rng(OsRng);
    let pk = XPublic::from(&sk);
    let sk_hex = hex::encode(sk.to_bytes());
    let pk_hex = hex::encode(pk.to_bytes());

    // 2) Payload clair
    let mint_block = PlainPayload::Mint {
        claim: None,
        outputs: vec![TxOutput::new(
            "wallet123".to_string(),
            "42.00000000".to_string(),
            None,
        )],
    };
    let pt = serde_json::to_vec(&mint_block).unwrap();

    // 3) Chiffrement
    let enc = EncryptedPayload::encrypt_for(&pt, &vec![pk_hex], pt.len() as u32).unwrap();

    // 4) Déchiffrement (type confidentiel → seulement après decrypt)
    let back = enc.decrypt_as_payload(&sk_hex).unwrap();

    // 5) Print uniquement le type
    match back {
        PlainPayload::Genesis => println!("Type = Genesis"),
        PlainPayload::Mint { .. } => println!("Type = Mint"),
        PlainPayload::TxUtxo(_) => println!("Type = TxUtxo"),
        PlainPayload::TokenBurn { .. } => println!("Type = TokenBurn"),
        PlainPayload::MarketSettle { .. } => println!("Type = MarketSettle"),
        PlainPayload::Milestone { .. } => println!("Type = Milestone"),
        PlainPayload::Nft(_) => println!("Type = Nft"),
        PlainPayload::ConfigUpdate(_) => println!("Type = ConfigUpdate"),
        PlainPayload::AcceptorUpdate { .. } => println!("Type = AcceptorUpdate"),
        PlainPayload::AssetTransferPolicySet { .. } => println!("Type = AssetTransferPolicySet"),
        PlainPayload::GovernanceProposal { .. } => println!("Type = GovernanceProposal"),
        PlainPayload::GovernanceEnact { .. } => println!("Type = GovernanceEnact"),
        PlainPayload::GovernanceCancel { .. } => println!("Type = GovernanceCancel"),
        PlainPayload::Reward { .. } => println!("Type = Reward"),
        PlainPayload::EncryptedReward { .. } => println!("Type = EncryptedReward"),
        PlainPayload::TokenCreate(_) => println!("Type = TokenCreate"),
        PlainPayload::SftClassCreate(_) => println!("Type = SftClassCreate"),
        PlainPayload::RoyaltyUpdate { .. } => println!("Type = RoyaltyUpdate"),
        PlainPayload::SponsorPolicyUpdate { .. } => println!("Type = SponsorPolicyUpdate"),
        PlainPayload::SponsorAllowlistUpdate { .. } => println!("Type = SponsorAllowlistUpdate"),
        PlainPayload::SponsorDeposit { .. } => println!("Type = SponsorDeposit"),
        PlainPayload::SponsorSettle { .. } => println!("Type = SponsorSettle"),
        PlainPayload::SponsorWithdraw { .. } => println!("Type = SponsorWithdraw"),
        PlainPayload::CustodialMint { .. } => println!("Type = CustodialMint"),
        PlainPayload::BridgeLock { .. } => println!("Type = BridgeLock"),
        PlainPayload::BridgeMint { .. } => println!("Type = BridgeMint"),
        PlainPayload::Freeze { .. } => println!("Type = Freeze"),
        PlainPayload::Unfreeze { .. } => println!("Type = Unfreeze"),
        PlainPayload::Seize { .. } => println!("Type = Seize"),
        PlainPayload::Reverse { .. } => println!("Type = Reverse"),
        PlainPayload::ContractRegister(_) => println!("Type = ContractRegister"),
        PlainPayload::ContractUpdate { .. } => println!("Type = ContractUpdate"),
        PlainPayload::LedgerOwnershipTransfer { .. } => println!("Type = LedgerOwnershipTransfer"),
        PlainPayload::CoordinatorKeyRotate { .. } => println!("Type = CoordinatorKeyRotate"),
        PlainPayload::ReserveSnapshot { .. } => println!("Type = ReserveSnapshot"),
        PlainPayload::ChainDay { .. } => println!("Type = ChainDay"),
        PlainPayload::GameSettle { .. } => println!("Type = GameSettle"),
        PlainPayload::HolderRewardPolicySet { .. } => println!("Type = HolderRewardPolicySet"),
        PlainPayload::HolderRewardPayout { .. } => println!("Type = HolderRewardPayout"),
    }

    // Vérif : bien du bon type
    assert!(matches!(back, PlainPayload::Mint { .. }));
}

// ── Roundtrip serde tests for compliance variants ─────────────────────────

#[test]
fn serde_roundtrip_freeze() {
    let payload = PlainPayload::Freeze {
        address: "8e1addr_test".into(),
        reason: "suspicious activity".into(),
    };
    let envelope = PayloadEnvelope::Plain(payload.clone());
    let json = serde_json::to_string(&envelope).unwrap();
    let back: PayloadEnvelope = serde_json::from_str(&json).unwrap();
    assert_eq!(back, envelope);
    assert!(matches!(
        back,
        PayloadEnvelope::Plain(PlainPayload::Freeze { .. })
    ));
}

#[test]
fn serde_roundtrip_unfreeze() {
    let payload = PlainPayload::Unfreeze {
        address: "8e1addr_test".into(),
        reason: "investigation complete".into(),
        freeze_block_id: "abc123def456".into(),
    };
    let envelope = PayloadEnvelope::Plain(payload);
    let json = serde_json::to_string(&envelope).unwrap();
    let back: PayloadEnvelope = serde_json::from_str(&json).unwrap();
    assert_eq!(back, envelope);
}

#[test]
fn serde_roundtrip_seize() {
    let payload = PlainPayload::Seize {
        from_address: "8e1target_addr".into(),
        inputs: vec![TxInput {
            out: pms_types_transaction::OutputId {
                txid: "tx123".into(),
                index: 0,
            },
        }],
        outputs: vec![TxOutput::new("8e1treasury", "500.0", None)],
        reason: "court order".into(),
        authorization: None,
    };
    let envelope = PayloadEnvelope::Plain(payload);
    let json = serde_json::to_string(&envelope).unwrap();
    let back: PayloadEnvelope = serde_json::from_str(&json).unwrap();
    assert_eq!(back, envelope);
}

#[test]
fn serde_roundtrip_reverse() {
    let payload = PlainPayload::Reverse {
        original_block_id: "block_abc123".into(),
        inputs: vec![TxInput {
            out: pms_types_transaction::OutputId {
                txid: "block_abc123".into(),
                index: 0,
            },
        }],
        outputs: vec![TxOutput::new("8e1original_sender", "100.0", None)],
        reason: "fraud detected".into(),
        authorization: None,
    };
    let envelope = PayloadEnvelope::Plain(payload);
    let json = serde_json::to_string(&envelope).unwrap();
    let back: PayloadEnvelope = serde_json::from_str(&json).unwrap();
    assert_eq!(back, envelope);
}

/// `ChainDay` (0.35.0 A6) : forme JSON stable (c'est ce que le block id hache).
#[test]
fn serde_roundtrip_chain_day() {
    let payload = PlainPayload::ChainDay { day: 20_440 };
    let json = serde_json::to_string(&payload).unwrap();
    println!("ChainDay json = {json}");
    assert_eq!(json, r#"{"ChainDay":{"day":20440}}"#);
    let back: PlainPayload = serde_json::from_str(&json).unwrap();
    assert_eq!(back, payload);
}

/// `GameSettle` (0.36.0 B1) : forme JSON stable et message signé golden.
/// Le hash a été calculé hors Rust (JSON compact écrit à la main, SHA-256) :
/// un réordonnancement des champs du message invaliderait toutes les
/// signatures déjà produites par un service, et ce test le voit.
#[test]
fn game_settle_shape_and_signing_message_golden() {
    use pms_types_payload::game_settle_signing_message;
    let outputs = vec![pms_types_transaction::TxOutput::new(
        "8e1alice".to_string(),
        "1.5".to_string(),
        Some("edenite".to_string()),
    )];
    let msg = game_settle_signing_message("pms-dev-v1", "eden", "edenite", "batch-1", 20_441, &outputs);
    println!("game settle message = {msg}");
    assert_eq!(msg, "8f78cc416e5567b591e09225140814fa6bb125bbc4dc69944f20f91a1b131a49");
    // `created_at` (assigné au persist) n'entre pas dans le message.
    let mut stamped = outputs.clone();
    stamped[0].created_at = Some(123);
    assert_eq!(
        game_settle_signing_message("pms-dev-v1", "eden", "edenite", "batch-1", 20_441, &stamped),
        msg
    );
    // Le ledger fait partie du message : un lot d'eden ne vaut rien sur main.
    assert_ne!(
        game_settle_signing_message("pms-dev-v1", "main", "edenite", "batch-1", 20_441, &outputs),
        msg
    );

    let payload = PlainPayload::GameSettle {
        asset_id: "edenite".into(),
        batch_id: "batch-1".into(),
        day: 20_441,
        outputs,
        service_pubkey_hex: "02ab".into(),
        service_signature_b64: "c2ln".into(),
    };
    let json = serde_json::to_string(&payload).unwrap();
    println!("GameSettle json = {json}");
    assert_eq!(
        json,
        r#"{"GameSettle":{"asset_id":"edenite","batch_id":"batch-1","day":20441,"outputs":[{"address":"8e1alice","amount":"1.5","asset_id":"edenite"}],"service_pubkey_hex":"02ab","service_signature_b64":"c2ln"}}"#
    );
    let back: PlainPayload = serde_json::from_str(&json).unwrap();
    assert_eq!(back, payload);

    // Les paiements sont les UTXOs créés par le bloc, dans l'ordre (index
    // d'outpoint) : c'est ce que lisent l'indexeur, l'historique et
    // l'inversion de conformité.
    let created = payload.outputs().expect("GameSettle creates UTXOs");
    println!("GameSettle outputs() = {created:?}");
    assert_eq!(created.len(), 1);
    assert_eq!((created[0].address.as_str(), created[0].amount.as_str()), ("8e1alice", "1.5"));
    assert_eq!(created[0].asset_id.as_deref(), Some("edenite"));
}

/// `BridgeLock` : le montant quitte le ledger (rien n'est créé pour lui), mais
/// le rendu de monnaie est créé ici — invisible à l'indexeur avant 0.36.0.
#[test]
fn bridge_lock_outputs_are_its_change_only() {
    let lock = |change: Vec<pms_types_transaction::TxOutput>| PlainPayload::BridgeLock {
        inputs: vec![],
        amount: "40".into(),
        asset_id: None,
        dest_ledger_id: "eden".into(),
        dest_address: "8e1bob".into(),
        change,
    };
    let with_change = lock(vec![pms_types_transaction::TxOutput::new("8e1alice".to_string(), "9".to_string(), None)]);
    let created = with_change.outputs();
    println!("BridgeLock(change 9) outputs() = {created:?} ; without change = {:?}", lock(vec![]).outputs());
    let created = created.expect("change is a created UTXO");
    assert_eq!((created.len(), created[0].address.as_str(), created[0].amount.as_str()), (1, "8e1alice", "9"));
    assert_eq!(lock(vec![]).outputs(), None, "nothing created without change");
}

/// B4e — an authorization field absent from historical JSON: parsing and
/// re-serialising a pre-0.37 privileged payload gives the SAME bytes, so its
/// commitment and block id do not change. With approvals, the field appears.
#[test]
fn historical_privileged_payloads_keep_their_exact_json() {
    let historical = [
        r#"{"Seize":{"from_address":"8e1a","inputs":[],"outputs":[],"reason":"court"}}"#,
        r#"{"CoordinatorKeyRotate":{"old_pk":"04aa","new_pk":"04bb","grace_window_seconds":0}}"#,
        r#"{"AcceptorUpdate":{"add":["8e1x"]}}"#,
    ];
    for json in historical {
        let p: PlainPayload = serde_json::from_str(json).unwrap();
        let back = serde_json::to_string(&p).unwrap();
        println!("{json}\n  → {back}");
        assert_eq!(back, json, "re-serialisation changed a historical payload");
        assert!(p.authorization().is_none());
    }
    let mut p: PlainPayload = serde_json::from_str(historical[0]).unwrap();
    *p.authorization_slot().unwrap() = Some(pms_types_payload::AuthorityAuthorization {
        request_id: "00".repeat(16),
        not_before_ms: 7,
        approvals: vec![],
    });
    let with = serde_json::to_string(&p).unwrap();
    println!("with approvals → {with}");
    assert!(with.contains(r#""authorization":{"request_id":"#), "{with}");
    let (kind, subject) = p.approval_subject().unwrap();
    assert_eq!(kind, "Seize");
    assert!(subject.to_string().find("authorization").is_none(), "the subject never contains the approvals");
}
