use serde::{Deserialize, Serialize};

/// Wallet info returned by POST /v1/wallet/create
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalletInfo {
    pub address: String,
    pub private_key_b64: String,
    #[serde(default)]
    pub private_key_hex: String,
    pub public_key_hex: String,
    pub x25519_pub_hex: String,
    #[serde(default)]
    pub mnemonic_words: Option<Vec<String>>,
}

/// Request for POST /v1/wallet/send-simple
#[derive(Debug, Serialize)]
pub struct SendSimpleRequest {
    pub private_key_b64: String,
    pub to: String,
    pub amount: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
}

/// Response from POST /v1/wallet/send-simple
#[derive(Debug, Deserialize)]
pub struct SendResponse {
    pub block_id: Option<String>,
    pub fee: Option<String>,
    /// Transfer fee charged by smart contract (same asset as transfer).
    /// Present when a TransferFee contract applies.
    #[serde(default)]
    pub transfer_fee: Option<String>,
    pub error: Option<String>,
}

/// Response from POST /v1/balance
#[derive(Debug, Deserialize)]
pub struct BalanceResponse {
    pub balance: String,
}

/// Request for POST /v1/balance
#[derive(Debug, Serialize)]
pub struct BalanceRequest {
    pub address: String,
}

/// Response from GET /v1/supply
#[derive(Debug, Deserialize)]
pub struct SupplyResponse {
    pub circulating_supply: String,
    pub utxo_count: u64,
}

/// Request for POST /admin/faucet
#[derive(Debug, Serialize)]
pub struct FaucetRequest {
    pub to: String,
    pub amount: String,
}

/// Response from POST /admin/faucet
#[derive(Debug, Deserialize)]
pub struct FaucetResponse {
    pub block_id: Option<String>,
    pub amount: Option<String>,
    pub error: Option<String>,
}

// ════════════════════════════════════════════════════════════════════════════
// Ledger Admin API
// ════════════════════════════════════════════════════════════════════════════

// ════════════════════════════════════════════════════════════════════════════
// Token Admin API
// ════════════════════════════════════════════════════════════════════════════

// ════════════════════════════════════════════════════════════════════════════
// NFT API
// ════════════════════════════════════════════════════════════════════════════

/// Request for POST /v1/nft/burn-batch-simple
#[derive(Debug, Serialize)]
pub struct BurnNftBatchSimpleRequest {
    pub private_key_b64: String,
    pub token_ids: Vec<String>,
}

/// Response from POST /v1/nft/burn-batch-simple
#[derive(Debug, Deserialize)]
pub struct BurnNftBatchSimpleResponse {
    pub status: Option<String>,
    pub block_id: Option<String>,
    pub token_ids: Option<Vec<String>>,
}

/// Request for POST /v1/dag/tips
#[derive(Debug, Serialize)]
pub struct TipsRequest {
    pub limit: usize,
}

// ════════════════════════════════════════════════════════════════════════════
// Smart Contract API (mirrors pms-types-contract)
// ════════════════════════════════════════════════════════════════════════════

// ════════════════════════════════════════════════════════════════════════════
// UTXO Query API
// ════════════════════════════════════════════════════════════════════════════

/// Single UTXO entry from GET /v1/wallet/{address}/utxos.
///
/// Field names match the server's `UtxoFlatItem` (camelCase via `#[serde(rename)]`).
#[derive(Debug, Deserialize)]
pub struct UtxoEntry {
    #[serde(alias = "txId", alias = "txid")]
    pub txid: String,
    #[serde(alias = "outIdx", alias = "index")]
    pub index: u32,
    pub amount: String,
    #[serde(default)]
    pub asset_id: Option<String>,
}

/// Response from GET /v1/wallet/{address}/utxos
#[derive(Debug, Deserialize)]
pub struct UtxosResponse {
    pub utxos: Vec<UtxoEntry>,
}

// ════════════════════════════════════════════════════════════════════════════
// Gas Pool API
// ════════════════════════════════════════════════════════════════════════════

/// Request for POST /admin/gas-pool/deposit
#[derive(Debug, Serialize)]
pub struct GasPoolDepositRequest {
    pub ledger_id: String,
    pub amount: String,
}

/// Response from POST /admin/gas-pool/deposit
#[derive(Debug, Deserialize)]
pub struct GasPoolDepositResponse {
    pub status: Option<String>,
    pub ledger_id: Option<String>,
    pub deposited: Option<String>,
    pub new_balance: Option<String>,
}
