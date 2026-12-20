// NOTE: Ces allow sont temporaires pour le pré-déploiement.
// Les warnings peuvent être refactorisés après le déploiement.
#![allow(clippy::collapsible_if)]
#![allow(clippy::needless_borrows_for_generic_args)]
#![allow(clippy::needless_borrow)]
#![allow(clippy::borrow_deref_ref)]
#![allow(clippy::unnecessary_to_owned)]
#![allow(unused_imports)]
#![allow(unused_variables)]
extern crate core;

use anyhow::Result;
use pms_storage::DagStorage;

mod authority;
mod block_submission;
mod helpers;
mod history_actions;
pub mod keygen;
mod repl;
mod utils;
mod wallet_actions;
mod wallet_mnemonic;

#[tokio::main]
async fn main() -> Result<()> {
    // Simple argument parsing to support scripting
    let args: Vec<String> = std::env::args().collect();

    if args.len() > 1 && args[1] == "gen-coordinator" {
        // Simple manual parsing to support optional flag anywhere
        let mut clean_args: Vec<String> = Vec::new();
        let mut force = false;
        let mut sealed = false;

        for arg in &args {
            if arg == "--force" {
                force = true;
            } else if arg == "--sealed" {
                sealed = true;
            } else {
                clean_args.push(arg.clone());
            }
        }

        if clean_args.len() < 4 || clean_args.len() > 5 {
            eprintln!(
                "Usage: tools-cli gen-coordinator <key_file> <json_file> [config_file] [--force] [--sealed]"
            );
            eprintln!(
                "  config_file: optionnel, met à jour coordinator_public_key automatiquement"
            );
            eprintln!("  --force: écrase les fichiers existants sans confirmation");
            eprintln!(
                "  --sealed: key_file devient une enveloppe chiffrée (passphrase via \
                 PMS_COORDINATOR_KEY_PASSPHRASE_FILE) et json_file ne contient que \
                 l'information publique — obligatoire pour le mainnet"
            );
            std::process::exit(1);
        }
        let key_path = &clean_args[2];
        let json_path = &clean_args[3];
        let config_path = clean_args.get(4).map(|s| s.as_str());
        if sealed {
            keygen::generate_sealed(key_path, json_path, config_path, force)?;
        } else {
            keygen::generate_and_save(key_path, json_path, config_path, force)?;
        }
        return Ok(());
    }

    // Commande pour dériver les clés coordinateur d'une clé privée existante et mettre à jour le config
    if args.len() > 1 && args[1] == "derive-coordinator" {
        if args.len() != 4 {
            eprintln!("Usage: tools-cli derive-coordinator <private_key_hex> <config_file>");
            eprintln!(
                "  Dérive les clés publiques (secp256k1 et x25519) et met à jour le fichier de config."
            );
            std::process::exit(1);
        }
        let priv_hex = &args[2];
        let config_path = &args[3];
        keygen::derive_and_update_config(priv_hex, config_path)?;
        return Ok(());
    }

    // Commande pour vérifier si ce nœud est le coordinateur
    if args.len() > 1 && args[1] == "check-coordinator" {
        if args.len() != 4 {
            eprintln!("Usage: tools-cli check-coordinator <key_file> <config_file>");
            eprintln!("  Vérifie si la clé privée correspond au coordinator_public_key du config");
            std::process::exit(1);
        }
        let key_path = &args[2];
        let config_path = &args[3];
        keygen::check_is_coordinator(key_path, config_path)?;
        return Ok(());
    }

    // Commande pour signer la liste des wallets treasury
    if args.len() > 1 && args[1] == "treasury-sign" {
        if args.len() != 4 {
            eprintln!("Usage: tools-cli treasury-sign <coordinator_key_file> <treasury_json_file>");
            eprintln!("  Signs the treasury wallets list with the coordinator's private key");
            eprintln!(
                "  coordinator_key_file: 64-hex key or sealed envelope (passphrase via \
                 PMS_COORDINATOR_KEY_PASSPHRASE_FILE)"
            );
            eprintln!();
            eprintln!("  The JSON file should have format:");
            eprintln!("  {{");
            eprintln!("    \"wallets\": [\"8e1addr1...\", \"8e1addr2...\"],");
            eprintln!("    \"signature\": \"\"");
            eprintln!("  }}");
            eprintln!();
            eprintln!("  The signature field will be updated with the coordinator's signature.");
            std::process::exit(1);
        }
        let key_path = &args[2];
        let json_path = &args[3];

        // Load coordinator private key — plain hex or sealed envelope.
        let coord = pms_wallet::node_key::load_coordinator_key_file_from_env(key_path)?;
        let key_hex = pms_wallet::node_key::Zeroizing::new(hex::encode(
            *pms_wallet::node_key::private_key_bytes(&coord)?,
        ));

        // Load treasury JSON
        let json_content = std::fs::read_to_string(json_path)
            .map_err(|e| anyhow::anyhow!("Failed to read treasury JSON: {}", e))?;

        let mut treasury: serde_json::Value = serde_json::from_str(&json_content)
            .map_err(|e| anyhow::anyhow!("Invalid JSON: {}", e))?;

        // Extract wallets
        let wallets: Vec<String> = treasury["wallets"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("Missing 'wallets' array in JSON"))?
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect();

        if wallets.is_empty() {
            eprintln!("Error: No wallets found in JSON");
            std::process::exit(1);
        }

        // Sign
        let signature = pms_config::sign_treasury_wallets(&wallets, &key_hex)
            .map_err(|e| anyhow::anyhow!("Signing failed: {}", e))?;

        // Update JSON
        treasury["signature"] = serde_json::Value::String(signature.clone());

        // Write back
        let updated_json = serde_json::to_string_pretty(&treasury)?;
        std::fs::write(json_path, updated_json)?;

        println!("✅ Treasury wallets signed successfully!");
        println!("   Wallets: {:?}", wallets);
        println!("   Signature: {}...", &signature[..32.min(signature.len())]);
        println!("   File updated: {}", json_path);

        return Ok(());
    }

    // Commande pour générer des wallets treasury avec de vraies adresses PMS
    if args.len() > 1 && args[1] == "treasury-generate" {
        let num_wallets: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(3);
        let output_dir = args
            .get(3)
            .map(|s| s.as_str())
            .unwrap_or("etc/pms/treasury-keys");
        let json_path = args
            .get(4)
            .map(|s| s.as_str())
            .unwrap_or("etc/pms/treasury-wallets.json");

        println!("═══════════════════════════════════════════════════════════════");
        println!("🏦 Treasury Wallet Generator (Real PMS Addresses)");
        println!("═══════════════════════════════════════════════════════════════");
        println!();

        // Create output directory
        std::fs::create_dir_all(output_dir)?;

        let mut addresses = Vec::new();
        let mut mnemonics_output = String::new();

        for i in 1..=num_wallets {
            let wallet = pms_wallet::Wallet::generate();
            let address = wallet.get_address("8e");
            let mnemonic_words = wallet.mnemonic_words.clone().unwrap_or_default();
            let mnemonic = mnemonic_words.join(" ");

            // Save individual wallet
            let wallet_json = serde_json::json!({
                "private_key_b64": wallet.private_key_b64,
                "public_key_hex": wallet.public_key_hex,
                "x25519_pub_hex": wallet.x25519_pub_hex,
                "address": address,
                "mnemonic": mnemonic
            });

            let wallet_path = format!("{}/treasury-{}.json", output_dir, i);
            // Created 0600 from the start (private key + mnemonic inside).
            pms_wallet::node_key::write_private_file(
                &wallet_path,
                serde_json::to_string_pretty(&wallet_json)?.as_bytes(),
            )?;

            println!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");
            println!("📍 Treasury Wallet #{}", i);
            println!("━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━");
            println!("   Address: {}", address);
            println!("   Saved to: {}", wallet_path);
            println!();
            println!("   ⚠️  MNEMONIC (SAVE THIS SECURELY):");
            println!("   ────────────────────────────────────");
            println!("   {}", mnemonic);
            println!();

            mnemonics_output.push_str(&format!(
                "\n━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━\n\
                Treasury Wallet #{}\n\
                Address: {}\n\
                Mnemonic: {}\n\
                ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━\n",
                i, address, mnemonic
            ));

            addresses.push(address);
        }

        // Create treasury-wallets.json
        let treasury_json = serde_json::json!({
            "wallets": addresses,
            "signature": ""
        });

        std::fs::write(json_path, serde_json::to_string_pretty(&treasury_json)?)?;

        println!("═══════════════════════════════════════════════════════════════");
        println!("📝 Treasury JSON created: {}", json_path);
        println!("   Total wallets: {}", addresses.len());
        println!("═══════════════════════════════════════════════════════════════");
        println!();
        println!("📋 SUMMARY - SAVE THESE MNEMONICS!");
        println!("{}", mnemonics_output);
        println!();
        println!("⚡ NEXT STEPS:");
        println!("1. Save the mnemonics above in a SECURE location");
        println!("2. Sign the treasury list:");
        println!(
            "   cargo run -p tools-cli -- treasury-sign <coordinator.key> {}",
            json_path
        );
        println!("3. Distribute {} to all nodes", json_path);

        return Ok(());
    }

    // Commande pour générer un wallet avec mnemonic (output JSON)
    if args.len() > 1 && args[1] == "wallet-generate" {
        let prefix = args.get(2).map(|s| s.as_str()).unwrap_or("pms");
        let wallet = pms_wallet::Wallet::generate();
        let address = wallet.get_address(prefix);
        let mnemonic = wallet.mnemonic_words.clone().unwrap_or_default().join(" ");

        // Get private key as hex
        let priv_b64 = &wallet.private_key_b64;
        let priv_bytes =
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, priv_b64)
                .unwrap_or_default();
        let priv_hex = hex::encode(&priv_bytes);

        let output = serde_json::json!({
            "private_key_hex": priv_hex,
            "private_key_b64": wallet.private_key_b64,
            "public_key_hex": wallet.public_key_hex,
            "x25519_pub_hex": wallet.x25519_pub_hex,
            "address": address,
            "mnemonic": mnemonic
        });
        println!("{}", serde_json::to_string_pretty(&output).unwrap());
        return Ok(());
    }

    // Commande utilitaire pour dériver l'adresse wallet depuis une clé privée hex
    if args.len() > 1 && args[1] == "key-to-wallet" {
        if args.len() != 3 {
            eprintln!("Usage: tools-cli key-to-wallet <private_key_hex>");
            std::process::exit(1);
        }
        let priv_hex = &args[2];
        let wallet = pms_wallet::Wallet::from_hex(priv_hex)
            .map_err(|e| anyhow::anyhow!("Invalid key: {}", e))?;
        println!("{}", wallet.get_address("pms"));
        return Ok(());
    }

    // Commande utilitaire pour obtenir la PubKey HEX (04...) depuis une clé privée
    if args.len() > 1 && args[1] == "priv-to-pub" {
        if args.len() != 3 {
            eprintln!("Usage: tools-cli priv-to-pub <private_key_hex>");
            std::process::exit(1);
        }
        let priv_hex = &args[2];

        // Note: pms-node uses compressed keys (03/02...) by default via to_sec1_bytes()
        // So we must output compressed for the Registry to match the Block signer.
        let priv_bytes =
            hex::decode(priv_hex).map_err(|e| anyhow::anyhow!("Invalid hex: {}", e))?;
        let signing_key = k256::ecdsa::SigningKey::from_slice(&priv_bytes)
            .map_err(|e| anyhow::anyhow!("Invalid key: {}", e))?;
        let verify_key = signing_key.verifying_key();
        println!(
            "{}",
            hex::encode(verify_key.to_encoded_point(true).as_bytes())
        );
        return Ok(());
    }

    // Commande pour afficher les versions (DAG, schema, logicielle)
    // Ouvre RocksDB en mode secondary (lecture seule, ne bloque pas le serveur)
    if args.len() > 1 && args[1] == "version" {
        let settings = pms_config::load_config()?;
        let tip_limit = pms_core::MAX_TIPS_CAP;
        let secondary_dir = format!("{}/cli-version-view", &settings.rocks.path);

        println!("PMS Version Info");
        println!("  Software:  {}", env!("CARGO_PKG_VERSION"));
        println!("  Protocol:  {}", settings.network.protocol_version);
        println!("  Network:   {}", settings.network.network_id);
        println!("  Mode:      {:?}", settings.network.mode);
        println!();

        let store_res = pms_storage::rocks_store::store::RocksStore::open_secondary(
            &settings.rocks.path,
            &secondary_dir,
            tip_limit,
            &settings.rocks.prefix,
        )
        .await;

        match store_res {
            Ok(store) => {
                let dag_version = store
                    .get_dag_version()
                    .await
                    .unwrap_or_else(|_| "1.0.0".into());
                let schema_version = store.get_version().await.unwrap_or(0);
                let block_count = store.block_count().await.unwrap_or(0);

                println!("Ledger (prefix '{}'):", settings.rocks.prefix);
                println!("  DAG version:    {}", dag_version);
                println!("  Schema version: {}", schema_version);
                println!("  Blocks:         {}", block_count);
            }
            Err(e) => {
                eprintln!("Could not open RocksDB ({}): {}", settings.rocks.path, e);
                eprintln!("DAG/Schema versions unavailable (DB not found or locked).");
            }
        }

        return Ok(());
    }

    // Commande headless pour envoyer des tokens sans interaction (pour scripts)
    if args.len() > 1 && args[1] == "tx" {
        if args.len() < 5 || args.len() > 6 {
            eprintln!("Usage: tools-cli tx <priv_key_hex> <dest_addr> <amount> [fee]");
            std::process::exit(1);
        }
        let priv_hex = &args[2];
        let dest_addr = &args[3];
        let amount_str = &args[4];
        let fee_str = args.get(5).map(|s| s.as_str()).unwrap_or("0");

        // Bootstrapping minimal pour DAG/Store en mode secondaire
        let settings = pms_config::load_config()?;
        let tip_limit = pms_core::MAX_TIPS_CAP;
        let secondary_dir = format!("{}/cli-tx-view", &settings.rocks.path);

        eprintln!(
            "🔌 CLI (Headless) -> RocksDB path='{}'",
            settings.rocks.path
        );

        let store_res = pms_storage::rocks_store::store::RocksStore::open_secondary(
            &settings.rocks.path,
            &secondary_dir,
            tip_limit,
            &settings.rocks.prefix,
        )
        .await;

        let (store, dag) = match store_res {
            Ok(s) => {
                let store = std::sync::Arc::new(s);
                let dag = pms_core::ConcurrentDag::bootstrap_from_store::<
                    pms_storage::rocks_store::store::RocksStore,
                >(&*store)
                .await?;
                (store, std::sync::Arc::new(dag))
            }
            Err(e) => {
                eprintln!("❌ Failed to open RocksDB: {}", e);
                std::process::exit(1);
            }
        };

        crate::block_submission::action_send_tokens_headless(
            &dag, &store, priv_hex, dest_addr, amount_str, fee_str,
        )
        .await?;

        return Ok(());
    }

    // Commande headless pour mint (pour scripts)
    if args.len() > 1 && args[1] == "mint" {
        if args.len() != 4 {
            eprintln!("Usage: tools-cli mint <priv_key_hex> <amount>");
            std::process::exit(1);
        }
        let priv_hex = &args[2];
        let amount_str = &args[3];

        // Bootstrapping minimal pour DAG/Store en mode secondaire
        let settings = pms_config::load_config()?;
        let tip_limit = pms_core::MAX_TIPS_CAP;
        let secondary_dir = format!("{}/cli-mint-view", &settings.rocks.path);

        eprintln!(
            "🔌 CLI (Headless Mint) -> RocksDB path='{}'",
            settings.rocks.path
        );

        let store_res = pms_storage::rocks_store::store::RocksStore::open_secondary(
            &settings.rocks.path,
            &secondary_dir,
            tip_limit,
            &settings.rocks.prefix,
        )
        .await;

        let (store, dag) = match store_res {
            Ok(s) => {
                let store = std::sync::Arc::new(s);
                let dag = pms_core::ConcurrentDag::bootstrap_from_store::<
                    pms_storage::rocks_store::store::RocksStore,
                >(&*store)
                .await?;
                (store, std::sync::Arc::new(dag))
            }
            Err(e) => {
                eprintln!("❌ Failed to open RocksDB: {}", e);
                std::process::exit(1);
            }
        };

        crate::block_submission::action_make_mint_headless(&dag, &store, priv_hex, amount_str)
            .await?;

        return Ok(());
    }

    // Commande pour chiffrer une clé coordinator existante (AES-256-GCM + argon2id)
    // — voir pms-wallet::key_encryption et audit finding H-key (v0.7.4).
    if args.len() > 1 && args[1] == "encrypt-coordinator-key" {
        if args.len() != 4 {
            eprintln!(
                "Usage: tools-cli encrypt-coordinator-key <in_plain_key_path> <out_enc_path>"
            );
            eprintln!();
            eprintln!(
                "  in_plain_key_path : 64-hex coordinator key (same format as gen-coordinator output)"
            );
            eprintln!(
                "  out_enc_path      : destination JSON envelope (e.g. /opt/pms/etc/pms/node.key.enc)"
            );
            eprintln!();
            eprintln!("  Passphrase source, in order:");
            eprintln!("    1. file named by PMS_COORDINATOR_KEY_PASSPHRASE_FILE (recommended)");
            eprintln!("    2. env var PMS_COORDINATOR_KEY_PASSPHRASE (not both)");
            eprintln!("    3. interactive prompt (stdin, no echo when stdin is a TTY)");
            std::process::exit(1);
        }
        let in_path = &args[2];
        let out_path = &args[3];

        // Read the plain key file — same parsing as the engine's plain-text path.
        let wallet = pms_wallet::Wallet::load_from_node_key_file(in_path)?;

        // Passphrase: file (PMS_COORDINATOR_KEY_PASSPHRASE_FILE) or env var,
        // else an interactive prompt with confirmation. Min 12 chars in all
        // cases (enforced by `seal_wallet_to_file`).
        let passphrase = match pms_wallet::node_key::resolve_passphrase_from_env(true)? {
            Some(p) => {
                eprintln!("[encrypt] using passphrase from {}", p.source);
                p
            }
            None => {
                let p1 = pms_wallet::node_key::Zeroizing::new(
                    rpassword::prompt_password("Passphrase (min 12 chars): ")
                        .map_err(|e| anyhow::anyhow!("read passphrase: {e}"))?,
                );
                let p2 = pms_wallet::node_key::Zeroizing::new(
                    rpassword::prompt_password("Confirm passphrase: ")
                        .map_err(|e| anyhow::anyhow!("read passphrase: {e}"))?,
                );
                if *p1 != *p2 {
                    anyhow::bail!("passphrases do not match");
                }
                pms_wallet::node_key::Passphrase {
                    value: p1,
                    source: pms_wallet::node_key::PassphraseSource::Prompt,
                }
            }
        };

        // Scelle puis rouvre et compare (dans `seal_wallet_to_file`).
        pms_wallet::node_key::seal_wallet_to_file(&wallet, &passphrase.value, out_path)?;

        println!("✅ Wrote encrypted coordinator key to {}", out_path);
        println!();
        println!("Deployment checklist:");
        println!(
            "  1. Move {} out of source control. Keep an offline backup.",
            in_path
        );
        println!(
            "  2. On the server, put the passphrase in a 0600 file mounted read-only and set"
        );
        println!("     PMS_COORDINATOR_KEY_PASSPHRASE_FILE to its path (mainnet: the only accepted source).");
        println!(
            "  3. Update [secrets].node_identity_key_encrypted_path = \"{}\" in config.",
            out_path
        );
        println!(
            "  4. Delete the plain key: on mainnet the engine refuses to boot while it exists."
        );
        return Ok(());
    }

    // B4d : clé du nœud dans un token PKCS#11 (feature `pkcs11`). Le token est
    // désigné par PMS_PKCS11_MODULE / PMS_PKCS11_TOKEN_LABEL /
    // PMS_PKCS11_KEY_LABEL, le PIN est lu dans PMS_PKCS11_PIN_FILE.
    if args.len() > 1 && (args[1] == "pkcs11-import" || args[1] == "pkcs11-keygen") {
        return run_pkcs11_command(&args);
    }

    // B4c (docs/KEY_CUSTODY.md §7.2) : exporte les secrets du nœud — clé X25519
    // et graines des 256 shards — calculés avec les dérivations v1 depuis la clé
    // existante, scellés à part (même passphrase). Les adresses ne changent pas,
    // et la clé de signature peut ensuite vivre dans un signataire matériel.
    if args.len() > 1 && args[1] == "export-node-secrets" {
        if args.len() != 4 {
            eprintln!("Usage: tools-cli export-node-secrets <coordinator_key_file> <out_node_secrets_enc>");
            eprintln!("  coordinator_key_file : 64-hex key or sealed envelope");
            eprintln!("  passphrase           : PMS_COORDINATOR_KEY_PASSPHRASE_FILE (same as the key's)");
            eprintln!("  then set [secrets].node_secrets_encrypted_path to the output");
            std::process::exit(1);
        }
        let wallet = pms_wallet::node_key::load_coordinator_key_file_from_env(&args[2])?;
        let pass = pms_wallet::node_key::resolve_passphrase_from_env(true)?.ok_or_else(|| {
            anyhow::anyhow!(
                "export-node-secrets needs {}",
                pms_wallet::node_key::PASSPHRASE_FILE_ENV
            )
        })?;
        let secrets = pms_wallet::NodeSecrets::derive_v1(&wallet)?;
        // `seal_to_file` rouvre le fichier et compare les octets. Contrôle
        // indépendant ici : la clé X25519 et le shard 0 sont ceux que la clé
        // publie déjà (son wallet et la dérivation historique).
        secrets.seal_to_file(&pass.value, &args[3])?;
        let shard0 = secrets.coord_shards(1)?.remove(0).get_address("8e");
        let legacy0 = pms_wallet::shard_derivation::derive_coord_shard_wallet(&wallet, 0)
            .map_err(anyhow::Error::msg)?
            .get_address("8e");
        if secrets.x25519_pub_hex() != wallet.x25519_pub_hex() || shard0 != legacy0 {
            anyhow::bail!("exported node secrets do not reproduce the key's X25519 key and shards");
        }
        println!("✅ Node secrets sealed: {} (passphrase: {})", args[3], pass.source);
        println!("   x25519_public_key = {}", secrets.x25519_pub_hex());
        println!("   shard 0           = {shard0}");
        println!("   Set [secrets].node_secrets_encrypted_path = \"{}\"", args[3]);
        return Ok(());
    }

    // Forge a CoordinatorKeyRotate block offline and print the signed
    // WireBlock JSON to stdout (or write it to --out). The operator
    // submits it to the running engine via the existing
    // `POST /v1/submit/block` endpoint. Audit item 8 (v0.7.4).
    if args.len() > 1 && args[1] == "authority-approve" {
        return authority::run_authority_approve(&args);
    }
    if args.len() > 1 && args[1] == "rotate-coordinator-key" {
        return run_rotate_coordinator_key(&args[2..]);
    }

    // Interactive REPL fallback
    repl::run().await
}

/// Forge a `CoordinatorKeyRotate` payload, sign it, and print the resulting
/// `WireBlock` JSON — or, with `--request-out`, write the approval request of
/// that rotation for the cold authority (0.37.0 B4e).
///
/// Args (named, parsed by hand to avoid pulling clap into a sub-binary that's
/// mostly a REPL):
///   tools-cli rotate-coordinator-key
///       --old-key <path> | --old-pk <hex>   current coordinator key (file) or public key
///       --new-key <path> | --new-pk <hex>   new coordinator key (file) or public key
///       --parent <block_id>       parent tip to attach the rotation block to
///       [--grace <seconds>]       grace window for old_pk; default 60
///       [--network-id <id>]       wire network id (default "pms-mainnet-v1")
///       [--ledger-id <id>]        ledger of the rotation (default "main")
///       [--protocol-version <n>]  wire protocol version (default 1)
///       [--request-out <file>]    write the approval request instead of a block
///       [--approvals <file>]      embed the approvals of that completed request
///       [--recovery]              recovery rotation (§4.4): signed by the NEW
///                                 key, grace 0, approvals required
///       [--out <file>]            write JSON here (default: stdout)
///
/// A normal rotation is signed by `--old-key`. Once an authority set is
/// installed, every rotation needs `--approvals`; a recovery rotation (the
/// current key lost or stolen) is signed by `--new-key` and needs only
/// `--old-pk`.
fn run_rotate_coordinator_key(args: &[String]) -> Result<()> {
    use pms_types::{ApprovedAct, AuthorityRequest, PayloadEnvelope, PlainPayload};
    use pms_utils::compute_block_id;
    use pms_wire::WireBlock;
    use std::collections::HashMap;

    // Tiny named-arg parser — keeps the dependency surface flat.
    let mut recovery = false;
    let mut named: HashMap<String, String> = HashMap::new();
    let mut i = 0usize;
    while i < args.len() {
        let key = &args[i];
        if key == "--recovery" {
            recovery = true;
            i += 1;
            continue;
        }
        if !key.starts_with("--") {
            anyhow::bail!("expected --flag, got {}", key);
        }
        let value = args
            .get(i + 1)
            .ok_or_else(|| anyhow::anyhow!("flag {} missing value", key))?;
        named.insert(key.trim_start_matches("--").to_string(), value.clone());
        i += 2;
    }
    let network_id = named
        .get("network-id")
        .cloned()
        .unwrap_or_else(|| "pms-mainnet-v1".into());
    let ledger_id = named
        .get("ledger-id")
        .cloned()
        .unwrap_or_else(|| pms_config::MAIN_LEDGER_ID.into());
    let protocol_version: u16 = named
        .get("protocol-version")
        .map(|s| s.parse::<u16>())
        .transpose()
        .map_err(|e| anyhow::anyhow!("--protocol-version must be u16: {e}"))?
        .unwrap_or(1);
    let grace_flag: Option<u64> = named
        .get("grace")
        .map(|s| s.parse::<u64>())
        .transpose()
        .map_err(|e| anyhow::anyhow!("--grace must be u64: {e}"))?;
    let grace_window_seconds = if recovery {
        if grace_flag.is_some_and(|g| g != 0) {
            anyhow::bail!("a recovery rotation revokes the old key at once: --grace must be 0");
        }
        0
    } else {
        grace_flag.unwrap_or(60)
    };
    let out_path = named.get("out").cloned();

    // Helper: plain 64-hex key or sealed envelope (one passphrase source for
    // both — PMS_COORDINATOR_KEY_PASSPHRASE_FILE — when both are sealed).
    let load_wallet = pms_wallet::node_key::load_coordinator_key_file_from_env;
    let old_wallet = named.get("old-key").map(|p| load_wallet(p)).transpose()?;
    let new_wallet = named.get("new-key").map(|p| load_wallet(p)).transpose()?;
    let pk_of = |wallet: &Option<pms_wallet::Wallet>, flag: &str| -> Result<String> {
        match (wallet, named.get(flag)) {
            (Some(w), _) => Ok(w.encoded_public_key()),
            (None, Some(pk)) => Ok(pk.trim().to_ascii_lowercase()),
            (None, None) => anyhow::bail!("missing --{}-key or --{flag}", &flag[..3]),
        }
    };
    let old_pk = pk_of(&old_wallet, "old-pk")?;
    let new_pk = pk_of(&new_wallet, "new-pk")?;
    if old_pk.eq_ignore_ascii_case(&new_pk) {
        anyhow::bail!(
            "old and new keys derive the same public key — refusing to forge a no-op rotation"
        );
    }

    let mut payload = PlainPayload::CoordinatorKeyRotate {
        old_pk: old_pk.clone(),
        new_pk: new_pk.clone(),
        grace_window_seconds,
        authorization: None,
    };

    if let Some(request_out) = named.get("request-out") {
        let request = AuthorityRequest::for_payload(
            &payload,
            &network_id,
            &ledger_id,
            pms_utils::ts_ms(),
            Vec::new(),
        )
        .ok_or_else(|| anyhow::anyhow!("a rotation always carries approvals"))?;
        authority::write_request(request_out, &request)?;
        eprintln!("✅ Wrote the approval request of this rotation to {request_out}");
        eprint!("{}", authority::describe(&request)?);
        eprintln!("Each approver: tools-cli authority-approve {request_out} --key <file> | --pkcs11 <toml>");
        eprintln!("Then: tools-cli rotate-coordinator-key … --approvals {request_out}");
        return Ok(());
    }
    if let Some(approved) = named.get("approvals") {
        let request = authority::read_request(approved)?;
        if request.network_id != network_id || request.ledger_id != ledger_id {
            anyhow::bail!(
                "{approved} approves a rotation on {}/{}, not on {network_id}/{ledger_id}",
                request.network_id,
                request.ledger_id
            );
        }
        match request.act().map_err(|e| anyhow::anyhow!("{approved}: {e}"))? {
            ApprovedAct::Payload(p) if p == payload => {}
            _ => anyhow::bail!("{approved} does not approve this rotation (keys or grace differ)"),
        }
        if request.approvals.is_empty() {
            anyhow::bail!("{approved} carries no approval yet");
        }
        payload = request
            .approved_payload()
            .map_err(|e| anyhow::anyhow!("{approved}: {e}"))?;
    } else if recovery {
        anyhow::bail!("a recovery rotation needs --approvals <completed request>");
    }
    let parent = named
        .get("parent")
        .ok_or_else(|| anyhow::anyhow!("missing --parent"))?
        .clone();
    // The current key signs a normal rotation; the NEW key a recovery one.
    let (signer, signer_flag) = if recovery {
        (new_wallet.as_ref(), "--new-key")
    } else {
        (old_wallet.as_ref(), "--old-key")
    };
    let signer = signer.ok_or_else(|| anyhow::anyhow!("signing this rotation needs {signer_flag}"))?;
    let envelope = PayloadEnvelope::Plain(payload);

    // Mirror the block construction the API does for any signed plain
    // block: parents[parent], nonce 0, payload-then-id.
    let parents = vec![parent.clone()];
    let nonce: u64 = 0;
    let id = compute_block_id(&parents, &Some(envelope.clone()), nonce);

    let payload_json =
        serde_json::to_string(&envelope).map_err(|e| anyhow::anyhow!("serialize payload: {e}"))?;

    let mut wire = WireBlock {
        id: id.clone(),
        parents: parents.clone(),
        payload_json: Some(payload_json),
        nonce,
        network_id,
        protocol_version,
        signer_pk_hex: signer.encoded_public_key(),
        signature_hex: String::new(),
        metadata: None,
    };
    let canonical = pms_wallet::signing_wire::canonical_wireblock_message(&wire);
    use pms_wallet::SignerBackend;
    wire.signature_hex = signer
        .sign(&canonical)
        .map_err(|e| anyhow::anyhow!("sign: {e}"))?;

    let json = serde_json::to_string_pretty(&wire)
        .map_err(|e| anyhow::anyhow!("serialize wire block: {e}"))?;
    if let Some(p) = out_path {
        std::fs::write(&p, &json).map_err(|e| anyhow::anyhow!("write {}: {e}", p))?;
        eprintln!("✅ Wrote signed CoordinatorKeyRotate block to {p}");
    } else {
        println!("{json}");
    }
    eprintln!();
    eprintln!("Submit it to the running engine with:");
    eprintln!(
        "  curl -sS -X POST -H 'Content-Type: application/json' \\\n       --data-binary @- <SUBMIT_URL>/v1/submit/block <<<'{json}'"
    );
    eprintln!();
    eprintln!("Block ID: {id}");
    eprintln!("Old PK  : {old_pk}");
    eprintln!("New PK  : {new_pk}");
    eprintln!("Grace   : {grace_window_seconds}s");
    eprintln!("Signer  : {}", if recovery { "new key (recovery)" } else { "current key" });
    Ok(())
}

/// The token of a TOML file: `[secrets.pkcs11]` of an engine config, or
/// `[pkcs11]` of an approver's file (module_path, token_label, key_label).
#[cfg(feature = "pkcs11")]
fn read_pkcs11_settings(path: &str) -> Result<pms_config::Pkcs11Settings> {
    let text = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("read {path}: {e}"))?;
    let root: toml::Value = toml::from_str(&text).map_err(|e| anyhow::anyhow!("parse {path}: {e}"))?;
    root.get("secrets")
        .and_then(|s| s.get("pkcs11"))
        .or_else(|| root.get("pkcs11"))
        .ok_or_else(|| anyhow::anyhow!("{path} has no [secrets.pkcs11] or [pkcs11] section"))?
        .clone()
        .try_into()
        .map_err(|e| anyhow::anyhow!("[pkcs11] in {path}: {e}"))
}

/// The token configuration of `p11`, the PIN read from the file named by
/// `PMS_PKCS11_PIN_FILE` (strict permissions).
#[cfg(feature = "pkcs11")]
fn pkcs11_config(p11: &pms_config::Pkcs11Settings) -> Result<pms_wallet::pkcs11::Pkcs11Config> {
    use pms_wallet::node_key::PKCS11_PIN_FILE_ENV;
    let pin_file = std::env::var(PKCS11_PIN_FILE_ENV)
        .ok()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| anyhow::anyhow!("{PKCS11_PIN_FILE_ENV} is not set"))?;
    pms_wallet::pkcs11::Pkcs11Config::with_pin_file(
        &p11.module_path,
        &p11.token_label,
        &p11.key_label,
        &pin_file,
        true,
    )
}

/// `pkcs11-import <config.toml> <coordinator_key_file>` et
/// `pkcs11-keygen <config.toml> <out_node_secrets_enc>` : le token est celui de
/// `[secrets.pkcs11]` de la config du moteur (une seule source de vérité), le
/// PIN est lu dans le fichier nommé par `PMS_PKCS11_PIN_FILE`.
#[cfg(feature = "pkcs11")]
fn run_pkcs11_command(args: &[String]) -> Result<()> {
    use pms_wallet::BlockSigner;
    use pms_wallet::node_key;
    use pms_wallet::pkcs11::{Pkcs11Config, Pkcs11Signer, generate_key, import_key};
    if args.len() != 4 {
        eprintln!("Usage: tools-cli pkcs11-import <config.toml> <coordinator_key_file>   (64-hex or sealed envelope)");
        eprintln!("       tools-cli pkcs11-keygen <config.toml> <out_node_secrets_enc>");
        eprintln!("  token : [secrets.pkcs11] of the engine config (module_path, token_label, key_label)");
        eprintln!("  PIN   : {} (0600)", node_key::PKCS11_PIN_FILE_ENV);
        eprintln!("  pkcs11-import: run `export-node-secrets` FIRST — once the key is in the");
        eprintln!("                 token, nothing can derive its X25519 key and shard seeds.");
        eprintln!("  pkcs11-keygen: new key, new X25519 key and shards; the node secrets are");
        eprintln!("                 sealed with {}.", node_key::PASSPHRASE_FILE_ENV);
        std::process::exit(1);
    }
    let p11 = read_pkcs11_settings(&args[2])?;
    let cfg = || pkcs11_config(&p11);
    if args[1] == "pkcs11-import" {
        let wallet = node_key::load_coordinator_key_file_from_env(&args[3])?;
        import_key(&cfg()?, &wallet)?;
        let signer = Pkcs11Signer::open(cfg()?)?;
        if signer.public_key_hex() != wallet.public_key_hex {
            anyhow::bail!("the token does not return the imported public key");
        }
        println!("✅ Key imported into token {:?} as {:?} (non-extractable)", p11.token_label, p11.key_label);
        println!("   public key = {}", signer.public_key_hex());
        println!("   Now delete every software copy of the key (envelope included).");
    } else {
        let pass = node_key::resolve_passphrase_from_env(true)?.ok_or_else(|| {
            anyhow::anyhow!("pkcs11-keygen needs {} to seal the node secrets", node_key::PASSPHRASE_FILE_ENV)
        })?;
        let pk = generate_key(&cfg()?, |secrets| secrets.seal_to_file(&pass.value, &args[3]))?;
        let secrets = pms_wallet::NodeSecrets::unseal_from_file(&args[3], &pass.value)?;
        let id = pms_wallet::NodeIdentity::new(std::sync::Arc::new(Pkcs11Signer::open(cfg()?)?), secrets)?;
        println!("✅ Key generated inside token {:?} as {:?}", p11.token_label, p11.key_label);
        println!("   coordinator_public_key        = \"{pk}\"");
        println!("   coordinator_x25519_public_key = \"{}\"", id.x25519_pub_hex());
        println!("   address                       = {}", id.get_address("8e"));
        println!("   node secrets sealed           : {}", args[3]);
    }
    Ok(())
}

#[cfg(not(feature = "pkcs11"))]
fn run_pkcs11_command(_args: &[String]) -> Result<()> {
    anyhow::bail!("this tools-cli was built without PKCS#11 support — rebuild with `--features pkcs11`")
}

