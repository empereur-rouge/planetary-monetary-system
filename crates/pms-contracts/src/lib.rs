//! # pms-contracts
//!
//! Crate dédié à l'évaluation des contrats déclaratifs PMS (module
//! [`engine`]) : évaluation pure, appelée par les handlers de `pms-server`.
//!
//! - `OnTransfer` + `TransferFee` → frais déductifs, évalués à la préparation
//!   d'un transfert ([`evaluate_transfer`]).
//! - `OnTokenBurn` + `MintNative` → mint de PMS natif sous budget d'émission,
//!   évalué par le handler de burn de token ([`evaluate_token_burn`]).
//! - [`simulate_contract`] → dry-run admin.
//!
//! Plus aucun contrat ne s'exécute sur un burn de NFT : l'action
//! `AccumulateRefund` et son listener EventBus ont été retirés en 0.36.0 ;
//! les gains de jeu passent par le payload `GameSettle`.

pub mod engine;

pub use engine::{
    ContractResult, ExistingContractMatch, MintNativeResult, SimulationEvent, SimulationResult,
    TransferFeeResult, evaluate_token_burn, evaluate_transfer, simulate_contract,
};
