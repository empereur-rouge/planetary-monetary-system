//! `pms-liabilities-verify` — vérifie une preuve de passif ou un snapshot
//! complet, sans le moteur (0.39.0 B5).
//!
//! ```text
//! pms-liabilities-verify proof <preuve.json> --coordinator <pk> [--latest <latest.json>] [--address <a>] [--network <id>]
//! pms-liabilities-verify snapshot <snapshot.jsonl> --coordinator <pk> [--network <id>]
//! ```
//!
//! `--latest` prend la réponse de `GET /v1/liabilities/latest` (`block_id` et
//! `commitment_id`) : la preuve doit alors porter exactement ce bloc et un
//! engagement de cette empreinte. Sans lui, le bloc de la preuve est
//! seulement **revendiqué** par l'opérateur.
//!
//! Code de sortie : `0` vérifié, `1` refusé, `2` usage.

use pms_liabilities::{LiabilitySnapshot, ProofBundle, VerifyExpectations};
use serde::Deserialize;
use std::fs::File;
use std::io::BufReader;
use std::process::ExitCode;

const USAGE: &str = "usage:
  pms-liabilities-verify proof <proof.json> --coordinator <pk> [--latest <latest.json>] [--address <a>] [--network <id>]
  pms-liabilities-verify snapshot <snapshot.jsonl> --coordinator <pk> [--network <id>]";

struct Args {
    command: String,
    file: String,
    coordinator: String,
    address: Option<String>,
    network: Option<String>,
    latest: Option<String>,
}

/// Réponse de `GET /v1/liabilities/latest`.
#[derive(Deserialize)]
struct Latest {
    block_id: String,
    commitment_id: String,
}

fn parse_args() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let command = it.next().ok_or("missing command")?;
    let file = it.next().ok_or("missing file")?;
    let (mut coordinator, mut address, mut network, mut latest) = (None, None, None, None);
    while let Some(flag) = it.next() {
        let value = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
        match flag.as_str() {
            "--coordinator" => coordinator = Some(value),
            "--address" => address = Some(value),
            "--network" => network = Some(value),
            "--latest" => latest = Some(value),
            other => return Err(format!("unknown flag {other}")),
        }
    }
    Ok(Args {
        command,
        file,
        coordinator: coordinator.ok_or("--coordinator is required")?,
        address,
        network,
        latest,
    })
}

fn asset_label(asset: Option<&str>) -> &str {
    asset.unwrap_or("(native)")
}

fn verify_proof(a: &Args) -> Result<(), String> {
    let f = File::open(&a.file).map_err(|e| format!("open {}: {e}", a.file))?;
    let bundle: ProofBundle =
        serde_json::from_reader(BufReader::new(f)).map_err(|e| format!("parse proof: {e}"))?;
    let latest: Option<Latest> = match &a.latest {
        Some(path) => {
            let f = File::open(path).map_err(|e| format!("open {path}: {e}"))?;
            Some(serde_json::from_reader(BufReader::new(f)).map_err(|e| format!("parse latest: {e}"))?)
        }
        None => None,
    };
    let verified = bundle
        .verify(&VerifyExpectations {
            coordinator_pk: &a.coordinator,
            network_id: a.network.as_deref(),
            address: a.address.as_deref(),
            published: latest.as_ref().map(|l| (l.block_id.as_str(), l.commitment_id.as_str())),
        })
        .map_err(|e| format!("REFUSED: {e}"))?;
    if latest.is_some() {
        println!("VERIFIED snapshot block {} (the published one)", bundle.block_id);
    } else {
        println!(
            "VERIFIED snapshot block {} (claimed: pass --latest <GET /v1/liabilities/latest> to bind it to the published root)",
            bundle.block_id
        );
    }
    println!(
        "  network={} ledger={} computed_at_ms={}",
        bundle.commitment.network_id, bundle.commitment.ledger_id, bundle.commitment.computed_at_ms
    );
    println!("  identity={}", bundle.identity);
    if verified.is_empty() {
        println!("  no balance in this snapshot");
    }
    for v in verified {
        println!(
            "  asset={} amount={} ({} shares) included in total={}",
            asset_label(v.asset_id.as_deref()),
            v.amount,
            v.shares,
            v.total
        );
    }
    Ok(())
}

fn verify_snapshot(a: &Args) -> Result<(), String> {
    let f = File::open(&a.file).map_err(|e| format!("open {}: {e}", a.file))?;
    let snap =
        LiabilitySnapshot::read_jsonl(BufReader::new(f)).map_err(|e| format!("REFUSED: {e}"))?;
    snap.commitment
        .verify(&a.coordinator, a.network.as_deref())
        .map_err(|e| format!("REFUSED: {e}"))?;
    println!("VERIFIED snapshot file for block {}", snap.block_id);
    println!(
        "  network={} ledger={} balances={} leaves={} commitment_id={}",
        snap.commitment.network_id,
        snap.commitment.ledger_id,
        snap.holder_count(),
        snap.leaf_count(),
        snap.commitment.id()
    );
    for ac in &snap.commitment.assets {
        println!(
            "  asset={} root={} total={} leaves={}",
            asset_label(ac.asset_id.as_deref()),
            ac.root,
            ac.total,
            ac.leaf_count
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let res = match args.command.as_str() {
        "proof" => verify_proof(&args),
        "snapshot" => verify_snapshot(&args),
        other => {
            eprintln!("unknown command {other}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(1)
        }
    }
}
