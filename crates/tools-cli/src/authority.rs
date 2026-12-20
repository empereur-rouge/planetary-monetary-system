//! Cold-authority approvals, offline (0.37.0 B4e, `docs/KEY_CUSTODY.md` §5.4).
//!
//! `tools-cli authority-approve <request.json> (--key <file> | --pkcs11 <file.toml>) [--yes]`
//!
//! The request is the document of `GET /admin/authority/requests/{id}` (or
//! the one `rotate-coordinator-key --request-out` writes). The tool
//!
//! 1. recomputes the message from the subject — it never signs a message it
//!    was handed, and refuses a file whose `message` differs;
//! 2. checks that the subject round-trips into the act it describes;
//! 3. shows the act and asks for confirmation (`--yes` to skip);
//! 4. signs with the approver key (plain/sealed key file, or a PKCS#11 token
//!    such as a YubiHSM), verifies its own signature, and adds the approval to
//!    the file in place. The completed file is the body of
//!    `POST /admin/authority/submit`.

use anyhow::{Result, anyhow, bail};
use pms_types::{ApprovedAct, AuthorityApproval, AuthorityRequest};
use pms_wallet::BlockSigner;
use std::io::IsTerminal;

/// The approver key: `--key <file>` (64-hex or sealed envelope, passphrase
/// from `PMS_COORDINATOR_KEY_PASSPHRASE_FILE`) or `--pkcs11 <file.toml>`
/// (`[pkcs11]` or `[secrets.pkcs11]`: module_path, token_label, key_label; PIN
/// from `PMS_PKCS11_PIN_FILE`).
pub fn load_signer(flag: &str, path: &str) -> Result<Box<dyn BlockSigner>> {
    match flag {
        "--key" => {
            let wallet = pms_wallet::node_key::load_coordinator_key_file_from_env(path)?;
            Ok(Box::new(pms_wallet::SoftwareSigner::new(wallet)?))
        }
        "--pkcs11" => load_pkcs11_signer(path),
        other => bail!("expected --key <file> or --pkcs11 <file.toml>, got {other}"),
    }
}

#[cfg(feature = "pkcs11")]
fn load_pkcs11_signer(path: &str) -> Result<Box<dyn BlockSigner>> {
    let cfg = crate::pkcs11_config(&crate::read_pkcs11_settings(path)?)?;
    Ok(Box::new(pms_wallet::pkcs11::Pkcs11Signer::open(cfg)?))
}

#[cfg(not(feature = "pkcs11"))]
fn load_pkcs11_signer(_path: &str) -> Result<Box<dyn BlockSigner>> {
    bail!("this tools-cli was built without PKCS#11 support — rebuild with `--features pkcs11`")
}

/// Reads a request file; refuses one whose informative `message` is not the
/// message its fields yield.
pub fn read_request(path: &str) -> Result<AuthorityRequest> {
    let text = std::fs::read_to_string(path).map_err(|e| anyhow!("read {path}: {e}"))?;
    let raw: serde_json::Value = serde_json::from_str(&text).map_err(|e| anyhow!("parse {path}: {e}"))?;
    let request: AuthorityRequest =
        serde_json::from_value(raw.clone()).map_err(|e| anyhow!("{path} is not an approval request: {e}"))?;
    if let Some(shown) = raw.get("message").and_then(|m| m.as_str()) {
        if shown != request.message() {
            bail!(
                "{path}: its `message` is not the one its subject yields — refusing (the \
                 approver signs only what it can read)"
            );
        }
    }
    Ok(request)
}

/// Writes `request` to `path` (pretty JSON, replaced atomically).
pub fn write_request(path: &str, request: &AuthorityRequest) -> Result<()> {
    let json = serde_json::to_string_pretty(request)?;
    let tmp = format!("{path}.tmp");
    std::fs::write(&tmp, json).map_err(|e| anyhow!("write {tmp}: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| anyhow!("rename {tmp} → {path}: {e}"))?;
    Ok(())
}

/// Human description of the approved act.
pub fn describe(request: &AuthorityRequest) -> Result<String> {
    let act = request
        .act()
        .map_err(|e| anyhow!("the request's subject is not a valid act: {e}"))?;
    let mut out = format!(
        "  network     : {}\n  ledger      : {}\n  act         : {}\n  request_id  : {}\n  not_before  : {} ms\n",
        request.network_id, request.ledger_id, request.kind, request.request_id, request.not_before_ms
    );
    for set in &request.required {
        out.push_str(&format!("  quorum      : {}\n", set.summary()));
    }
    match act {
        ApprovedAct::Proposal(d) => {
            out.push_str(&format!(
                "  tier        : {:?}\n  reason      : {}\n  change      : {}\n",
                d.tier,
                d.reason,
                serde_json::to_string_pretty(&d.update)?
            ));
        }
        ApprovedAct::Payload(p) => {
            if let pms_types::PlainPayload::LedgerOwnershipTransfer { .. } = p {
                out.push_str(
                    "  ⚠ the new owner is encrypted in the payload: confirm it out of band, \
                     then check GET /admin/ledgers/{id} after the transfer\n",
                );
            }
            out.push_str(&format!("  payload     : {}\n", serde_json::to_string_pretty(&request.subject)?));
        }
    }
    out.push_str(&format!("  approvals   : {} so far\n", request.approvals.len()));
    Ok(out)
}

/// `authority-approve <request.json> (--key <file> | --pkcs11 <file.toml>) [--yes]`.
pub fn run_authority_approve(args: &[String]) -> Result<()> {
    let usage = "Usage: tools-cli authority-approve <request.json> (--key <key_file> | --pkcs11 <approver.toml>) [--yes]";
    let (path, flag, key, yes) = match args {
        [_, _, path, flag, key] => (path, flag, key, false),
        [_, _, path, flag, key, y] if y == "--yes" => (path, flag, key, true),
        _ => bail!("{usage}"),
    };
    let mut request = read_request(path)?;
    let summary = describe(&request)?;
    let signer = load_signer(flag, key)?;
    let pk = signer.public_key_hex().to_ascii_lowercase();
    if !request.required.is_empty() && !request.required.iter().any(|s| s.contains(&pk)) {
        bail!("key {}… is not an approver of this request", &pk[..16.min(pk.len())]);
    }
    eprintln!("Approval request:\n{summary}  approver    : {pk} ({})", signer.backend_name());
    if !yes {
        if !std::io::stdin().is_terminal() {
            bail!("not a terminal: re-run with --yes once the act above is checked");
        }
        let ok = dialoguer::Confirm::new()
            .with_prompt(format!("Approve this {}?", request.kind))
            .default(false)
            .interact()?;
        if !ok {
            bail!("not approved");
        }
    }
    let message = request.message();
    let signature_b64 = signer.sign(&message).map_err(|e| anyhow!("sign: {e:?}"))?;
    pms_core::validations::signature::verify_detached_signature(message.as_bytes(), &pk, &signature_b64)
        .map_err(|e| anyhow!("the new approval does not verify: {e:?}"))?;
    request.add_approval(AuthorityApproval {
        pubkey_hex: pk,
        signature_b64,
    });
    write_request(path, &request)?;
    let need: Vec<String> = request.required.iter().map(|s| s.summary()).collect();
    println!(
        "✅ Approval added to {path} ({} approval(s){}).",
        request.approvals.len(),
        if need.is_empty() {
            String::new()
        } else {
            format!(", quorum {}", need.join(" + "))
        }
    );
    println!("   Submit once the quorum is reached: POST the file to /admin/authority/submit");
    Ok(())
}
