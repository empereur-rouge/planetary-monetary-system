//! Cold authority, end to end over HTTP (0.37.0 B4e, `docs/KEY_CUSTODY.md`
//! §4–§6): the operator's whole ceremony against a full in-process engine.
//!
//! 1. Installing an approver set is itself a request: the proposal answers
//!    `409/3078` with a `request_id`, the document names the NEW set (proof
//!    of possession), two of its three keys approve, the submission announces
//!    it (instant: a tightening), the enact installs it.
//! 2. A seize answers `409/3078`; one approval → `422/3079` "quorum not
//!    reached"; two → the seize is persisted and the victim is emptied; the
//!    same document again → `3079` "already used"; a document whose subject
//!    was changed after signing → `3079` "invalid approval signature".
//! 3. A loosening proposal (removing the set) needs the quorum and keeps its
//!    full timelock; it is announced at submission, not before the approvals.
//! 4. A bridge mint towards a custom ledger whose own set is installed through
//!    `/l/{id}/admin/governance/propose` → `409/3078` on the custom ledger;
//!    the approved mint is delivered through `/admin/authority/submit`.
//! 5. A ledger ownership transfer → `409/3078`; once approved, the submission
//!    persists it AND applies the new owner pair read from the approved block.
//! 6. (security review, B4f) a transfer anchored on a custom ledger and approved
//!    by that ledger's own set is refused (`400/2030`): ownership lives on
//!    `main`, under `main`'s set.
//!
//! The approvers sign the document exactly as `tools-cli authority-approve`
//! does (`AuthorityRequest::message`, recomputed from the subject); the CLI
//! itself is tested in `crates/tools-cli/tests/authority_cli.rs`.
//!
//! Run: `cargo test --release -p pms-server --test cold_authority_e2e -- --ignored --test-threads=4 --nocapture`

mod sandbox;

use anyhow::Result;
use pms_config::AuthoritySet;
use pms_types::{AuthorityApproval, AuthorityRequest};
use pms_wallet::{SignerBackend, Wallet};
use reqwest::StatusCode;
use rust_decimal::Decimal;
use sandbox::*;
use serde_json::{Value, json};
use std::str::FromStr;
use std::time::Duration;
use tokio::time::sleep;

fn set_of(w: &[Wallet], threshold: u8) -> AuthoritySet {
    AuthoritySet {
        threshold,
        approvers: w.iter().map(|w| w.public_key_hex.to_ascii_lowercase()).collect(),
    }
}

/// What an approver does with `tools-cli authority-approve`.
fn approve(request: &mut AuthorityRequest, who: &[&Wallet]) {
    let message = request.message();
    for w in who {
        request.add_approval(AuthorityApproval {
            pubkey_hex: w.public_key_hex.to_ascii_lowercase(),
            signature_b64: w.sign(&message).expect("sign"),
        });
    }
}

/// The `request_id` of a `409/3078` answer.
fn request_id(label: &str, st: StatusCode, body: &Value) -> String {
    println!("[{label}] → {st} {body}");
    assert_eq!(st, StatusCode::CONFLICT, "{label}: {body}");
    assert_eq!(body["code"], json!(3078), "{label}: {body}");
    let id = body["request_id"].as_str().expect("request_id").to_string();
    assert_eq!(id.len(), 32, "{label}: {body}");
    assert!(body["message"].as_str().unwrap().contains(&id), "{body}");
    id
}

/// `GET /admin/authority/requests/{id}` — checks the served message is the
/// one the subject yields.
async fn fetch(sb: &Sandbox, id: &str) -> AuthorityRequest {
    let (st, doc) = sb.admin_get(&format!("/admin/authority/requests/{id}")).await;
    println!("[request {id}] → {st} kind={} ledger={} required={}", doc["kind"], doc["ledger_id"], doc["required"]);
    assert_eq!(st, StatusCode::OK, "{doc}");
    let request: AuthorityRequest = serde_json::from_value(doc.clone()).expect("request document");
    assert_eq!(doc["message"].as_str(), Some(request.message().as_str()));
    assert!(request.approvals.is_empty());
    request
}

async fn submit(sb: &Sandbox, request: &AuthorityRequest) -> (StatusCode, Value) {
    let (st, body) = sb
        .admin_post("/admin/authority/submit", serde_json::to_value(request).unwrap())
        .await;
    sleep(Duration::from_millis(300)).await;
    (st, body)
}

fn d(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
#[ignore]
async fn the_cold_authority_ceremony_over_http() -> Result<()> {
    let sb = boot_sandbox().await?;
    let w: Vec<Wallet> = (0..3).map(|_| Wallet::generate()).collect();
    let set = set_of(&w, 2);

    // ── 1. install the set: its own quorum is required (proof of possession) ──
    let (st, body) = sb
        .admin_post(
            "/admin/governance/propose",
            json!({ "update": { "SetAuthority": { "authority": set } }, "tier": "Constitution",
                    "reason": "install the mainnet approvers" }),
        )
        .await;
    let id = request_id("install proposal", st, &body);
    let mut install = fetch(&sb, &id).await;
    assert_eq!(install.kind, "GovernanceProposal");
    assert_eq!(install.ledger_id, "main");
    assert_eq!(install.network_id, sb.state.settings.network.network_id);
    assert_eq!(install.required, vec![set.clone()], "the new set must prove possession");
    let (st, listed) = sb.admin_get("/admin/authority/requests").await;
    println!("[requests] → {st} {listed}");
    assert_eq!(listed["count"], json!(1));

    let (st, body) = submit(&sb, &install).await;
    println!("[install, no approval] → {st} {body}");
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert!(body["message"].as_str().unwrap().contains("no approval yet"), "{body}");

    approve(&mut install, &[&w[0], &w[2]]);
    let (st, body) = submit(&sb, &install).await;
    println!("[install, 2/3] → {st} {body}");
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["instant"], json!(true), "installing a first set tightens");
    assert!(body["announced_at_ms"].as_u64().unwrap() >= install.not_before_ms);
    let proposal_id = body["proposal_id"].as_str().unwrap().to_string();
    let (st, gone) = sb.admin_get(&format!("/admin/authority/requests/{id}")).await;
    println!("[request after submit] → {st} {gone}");
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, body) = sb
        .admin_post(&format!("/admin/governance/enact/{proposal_id}"), json!({ "reason": "install" }))
        .await;
    sleep(Duration::from_millis(300)).await;
    println!("[enact install] → {st} {body}");
    assert!(st.is_success(), "{body}");
    let (_, cfg) = sb.admin_get("/admin/config").await;
    println!("[config] authority = {}", cfg["authority"]);
    assert_eq!(cfg["authority"]["threshold"], json!(2), "{cfg}");

    // ── 2. a seize now needs 2-of-3 ──
    let victim = Wallet::generate().get_address("8e");
    sb.faucet_mint(None, &victim, "40").await?;
    sleep(Duration::from_millis(300)).await;
    let (st, body) = sb
        .admin_post("/admin/compliance/seize", json!({ "address": victim, "reason": "court order 42" }))
        .await;
    let id = request_id("seize", st, &body);
    assert_eq!(sb.get_balance("main", &victim).await?, d("40"), "nothing seized without approvals");
    let mut seize = fetch(&sb, &id).await;
    assert_eq!(seize.kind, "Seize");
    assert_eq!(seize.required, vec![set.clone()]);

    approve(&mut seize, &[&w[1]]);
    let (st, body) = submit(&sb, &seize).await;
    println!("[seize, 1/3] → {st} {body}");
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], json!(3079));
    assert!(body["message"].as_str().unwrap().contains("quorum not reached for the 2-of-3 set (1/2)"), "{body}");
    assert_eq!(sb.get_balance("main", &victim).await?, d("40"));

    let mut tampered = seize.clone();
    approve(&mut seize, &[&w[2]]);
    let (st, body) = submit(&sb, &seize).await;
    let left = sb.get_balance("main", &victim).await?;
    println!("[seize, 2/3] → {st} {body} ; victim = {left}");
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["kind"], json!("Seize"));
    assert!(body["block_id"].as_str().is_some_and(|b| b.len() == 64), "{body}");
    assert_eq!(left, Decimal::ZERO);

    let (st, body) = submit(&sb, &seize).await;
    println!("[seize, same document again] → {st} {body}");
    assert_eq!(body["code"], json!(3079), "{body}");
    assert!(body["message"].as_str().unwrap().contains("approval already used"), "{body}");

    // Approvals of one act reused on another (subject edited after signing).
    approve(&mut tampered, &[&w[2]]);
    tampered.subject["Seize"]["reason"] = json!("something else");
    let (st, body) = submit(&sb, &tampered).await;
    println!("[seize, subject changed after signing] → {st} {body}");
    assert_eq!(body["code"], json!(3079), "{body}");
    assert!(body["message"].as_str().unwrap().contains("invalid approval signature"), "{body}");

    // ── 3. loosening (removing the set): quorum + full timelock ──
    let (st, body) = sb
        .admin_post(
            "/admin/governance/propose",
            json!({ "update": { "SetAuthority": { "authority": null } }, "tier": "Constitution",
                    "reason": "retire the approvers" }),
        )
        .await;
    let id = request_id("removal proposal", st, &body);
    let mut removal = fetch(&sb, &id).await;
    assert_eq!(removal.required, vec![set.clone()]);
    approve(&mut removal, &[&w[0], &w[1]]);
    let (st, body) = submit(&sb, &removal).await;
    println!("[removal, 2/3] → {st} {body}");
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["instant"], json!(false), "a loosening keeps its timelock");
    let announced = body["announced_at_ms"].as_u64().unwrap();
    let enact_after = body["enact_after_ms"].as_u64().unwrap();
    println!("[removal] timelock = {} days", (enact_after - announced) / pms_config::DAY_MS);
    assert!(announced >= removal.not_before_ms);
    assert!(enact_after - announced >= 45 * pms_config::DAY_MS, "{body}");
    let (st, body) = sb
        .admin_post(&format!("/admin/governance/enact/{}", body["proposal_id"].as_str().unwrap()), json!({}))
        .await;
    println!("[enact removal at once] → {st} {body}");
    assert!(!st.is_success(), "the timelock holds");

    // ── 4. bridge mint towards a ledger with its own set ──
    sb.create_ledger("vault", "vault-net", "vault", "VLT").await?;
    let v: Vec<Wallet> = (0..2).map(|_| Wallet::generate()).collect();
    let vault_set = set_of(&v, 1);
    let (st, body) = sb
        .admin_post_ledger(
            "vault",
            "/admin/governance/propose",
            json!({ "update": { "SetAuthority": { "authority": vault_set } }, "tier": "Constitution",
                    "reason": "vault approvers" }),
        )
        .await;
    let id = request_id("vault install", st, &body);
    let mut vault_install = fetch(&sb, &id).await;
    assert_eq!(vault_install.ledger_id, "vault");
    approve(&mut vault_install, &[&v[1]]);
    let (st, body) = submit(&sb, &vault_install).await;
    println!("[vault install, via the main route] → {st} {body}");
    assert_eq!(st, StatusCode::OK, "{body}");
    let (st, body) = sb
        .admin_post_ledger(
            "vault",
            &format!("/admin/governance/enact/{}", body["proposal_id"].as_str().unwrap()),
            json!({}),
        )
        .await;
    sleep(Duration::from_millis(300)).await;
    println!("[vault enact] → {st} {body}");
    assert!(st.is_success(), "{body}");

    let alice = Wallet::generate().get_address("8e");
    sb.faucet_mint(None, &alice, "100").await?;
    let (st, b) = sb.admin_post("/admin/bridge/enable", json!({ "ledger_a": "main", "ledger_b": "vault" })).await;
    println!("[bridge] enable main ↔ vault → {st} {b}");
    assert!(st.is_success());
    sleep(Duration::from_millis(300)).await;
    let (st, body) = sb
        .admin_post(
            "/admin/bridge/transfer",
            json!({ "from_ledger": "main", "to_ledger": "vault", "from_address": alice,
                    "to_address": alice, "amount": "25" }),
        )
        .await;
    let id = request_id("bridge transfer", st, &body);
    assert_eq!(sb.get_balance("vault", &alice).await?, Decimal::ZERO, "no mint without approval");
    let mut mint = fetch(&sb, &id).await;
    assert_eq!((mint.kind.as_str(), mint.ledger_id.as_str()), ("BridgeMint", "vault"));
    assert_eq!(mint.required, vec![vault_set.clone()]);
    approve(&mut mint, &[&v[0]]);
    let (st, body) = submit(&sb, &mint).await;
    let on_vault = sb.get_balance("vault", &alice).await?;
    println!("[bridge mint, 1/2 of vault] → {st} {body} ; alice on vault = {on_vault}");
    assert_eq!(st, StatusCode::CREATED, "{body}");
    assert_eq!(on_vault, d("25"));
    let (st, body) = submit(&sb, &mint).await;
    println!("[bridge mint again] → {st} {body}");
    assert_eq!(body["code"], json!(3050), "already delivered: {body}");

    // ── 5. ledger ownership transfer (recorded on main, applied at submission) ──
    let owner = Wallet::generate();
    let (st, body) = sb
        .admin_post(
            "/admin/ledgers/vault/transfer-ownership",
            json!({ "new_owner_pubkey": owner.public_key_hex, "new_owner_x25519_pubkey": owner.x25519_pub_hex(),
                    "reason": "vault handed to its operator" }),
        )
        .await;
    let id = request_id("ledger transfer", st, &body);
    let (_, before) = sb.admin_get("/admin/ledgers/vault").await;
    println!("[vault owner before approval] {}", before["owner_pubkey"]);
    assert_ne!(before["owner_pubkey"], json!(owner.public_key_hex), "nothing applied without approvals");
    let mut transfer = fetch(&sb, &id).await;
    assert_eq!((transfer.kind.as_str(), transfer.ledger_id.as_str()), ("LedgerOwnershipTransfer", "main"));
    approve(&mut transfer, &[&w[0], &w[1]]);
    let (st, body) = submit(&sb, &transfer).await;
    let (_, after) = sb.admin_get("/admin/ledgers/vault").await;
    // The X25519 key is not in the HTTP view: read the live ledger definition.
    let def = sb.state.ledger_mgr.as_ref().unwrap().get("vault").unwrap().def.clone();
    println!(
        "[ledger transfer, 2/3] → {st} {body} ; vault owner = {} / x25519 {:?}",
        after["owner_pubkey"], def.owner_x25519_pubkey
    );
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body["new_owner"], json!(owner.public_key_hex));
    assert_eq!(after["owner_pubkey"], json!(owner.public_key_hex), "{after}");
    assert_eq!(def.owner_x25519_pubkey.as_deref(), Some(owner.x25519_pub_hex()));

    // ── 6. security review (B4f): a transfer anchored on another ledger ──
    // The operator holds the vault set's keys (installed in step 4): a
    // transfer of `vault` approved by THAT set, anchored on `vault`, must not
    // bypass main's quorum.
    // The payload is the route's own (main's request), re-anchored on vault.
    let mallory = Wallet::generate();
    let (st, body) = sb
        .admin_post(
            "/admin/ledgers/vault/transfer-ownership",
            json!({ "new_owner_pubkey": mallory.public_key_hex, "new_owner_x25519_pubkey": mallory.x25519_pub_hex(),
                    "reason": "takeover" }),
        )
        .await;
    let id = request_id("takeover transfer on main", st, &body);
    let forged = match fetch(&sb, &id).await.act().expect("act") {
        pms_types::ApprovedAct::Payload(p) => p,
        other => panic!("{other:?}"),
    };
    let vault_net = mint.network_id.clone();
    let mut takeover = AuthorityRequest::for_payload(&forged, &vault_net, "vault", pms_utils::ts_ms(), vec![]).unwrap();
    approve(&mut takeover, &[&v[0]]);
    let (st, body) = submit(&sb, &takeover).await;
    let def = sb.state.ledger_mgr.as_ref().unwrap().get("vault").unwrap().def.clone();
    println!("[transfer anchored on vault, approved by vault's set] → {st} {body} ; vault owner = {:?}", def.owner_pubkey);
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], json!(2030), "{body}");
    assert!(body["message"].as_str().unwrap().contains("recorded on the main ledger only"), "{body}");
    assert_eq!(def.owner_pubkey.as_deref(), Some(owner.public_key_hex.as_str()), "owner unchanged");
    Ok(())
}
