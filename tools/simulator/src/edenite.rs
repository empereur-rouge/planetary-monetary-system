//! Client HTTP du service de jeu `edenite-pms` (0.36.0 B1e).
//!
//! Le simulateur ne connaît plus aucune règle des cubes : il demande au
//! service d'émettre des cubes pour un joueur, brûle lui-même ces cubes sur le
//! moteur avec la clé du joueur, puis déclare le bloc de burn au service, qui
//! crédite les gains et les règle en EDN par lots `GameSettle`.
//!
//! API du service (cf. `edenite-pms/README.md`) : `Authorization: Bearer
//! <token de jeu>`, erreurs `{"code": N, "message": "…"}`.

use crate::error::{SimError, SimResult};
use reqwest::Client;
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

/// Un cube émis par le service.
#[derive(Debug, Clone, Deserialize)]
pub struct MintedCube {
    /// Id du token NFT sur le ledger du jeu.
    pub token_id: String,
}

/// Réponse de `POST /v1/players/{addr}/cubes`.
#[derive(Debug, Clone, Deserialize)]
pub struct MintCubesResponse {
    /// Cubes effectivement émis (les émissions refusées par le moteur n'y
    /// figurent pas).
    pub minted: Vec<MintedCube>,
}

/// Réponse de `POST /v1/players/{addr}/burns`.
#[derive(Debug, Clone, Deserialize)]
pub struct ClaimBurnResponse {
    /// Ids des cubes du jeu crédités par ce burn.
    pub cubes: Vec<String>,
    /// Gain crédité (en attente de règlement), en EDN.
    pub credited: serde_json::Value,
}

/// Client du service `edenite-pms`.
#[derive(Clone)]
pub struct EdeniteClient {
    http: Client,
    base_url: String,
    token: String,
}

impl EdeniteClient {
    /// `base_url` sans `/` final ; `token` = token « jeu » du service.
    pub fn new(base_url: &str, token: &str) -> SimResult<Self> {
        let http = Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| SimError::Other(anyhow::anyhow!("edenite http client: {e}")))?;
        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
            token: token.to_string(),
        })
    }

    /// URL de base du service (journaux).
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// `GET /healthz` — le service et sa base répondent.
    pub async fn healthz(&self) -> SimResult<bool> {
        let resp = self
            .http
            .get(format!("{}/healthz", self.base_url))
            .send()
            .await?;
        Ok(resp.status().is_success())
    }

    /// `POST /v1/players/{player}/cubes` — émet `count` cubes pour `player`.
    pub async fn mint_cubes(&self, player: &str, count: usize) -> SimResult<MintCubesResponse> {
        self.post(&format!("/v1/players/{player}/cubes"), json!({ "count": count }))
            .await
    }

    /// `POST /v1/players/{player}/burns` — déclare le bloc de burn `block_id`.
    pub async fn claim_burn(&self, player: &str, block_id: &str) -> SimResult<ClaimBurnResponse> {
        self.post(
            &format!("/v1/players/{player}/burns"),
            json!({ "block_id": block_id }),
        )
        .await
    }

    async fn post<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: serde_json::Value,
    ) -> SimResult<T> {
        let resp = self
            .http
            .post(format!("{}{}", self.base_url, path))
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await?;
        let status = resp.status();
        if !status.is_success() {
            return Err(SimError::ServerError {
                status: status.as_u16(),
                message: resp.text().await.unwrap_or_default(),
            });
        }
        Ok(resp.json::<T>().await?)
    }
}

/// Faut-il abandonner la déclaration d'un burn (le service affirme qu'elle ne
/// pourra jamais aboutir) plutôt que la réessayer ? `3002` (pas un burn de
/// cubes de ce joueur) et `3003` (déjà déclaré) sont définitifs ; `3001`
/// (bloc introuvable) aussi après quelques essais, le temps que le bloc soit
/// lisible. Réseau, `5002`, `5xx` : transitoire.
///
/// Un `3003` reçu au RÉESSAI d'un envoi resté sans réponse lisible signifie
/// que le premier envoi a crédité : voir [`claim_was_already_credited`].
pub fn claim_is_final(err: &SimError, attempts: u32) -> bool {
    match err.api_code() {
        Some(3002) | Some(3003) => true,
        Some(3001) => attempts >= 3,
        _ => false,
    }
}

/// Le service répond `3003` (déjà déclaré) à un réessai : le premier envoi,
/// dont la réponse n'a pas pu être lue, a bel et bien crédité ce burn.
pub fn claim_was_already_credited(err: &SimError, attempts: u32) -> bool {
    attempts > 1 && err.api_code() == Some(3003)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(code: u64) -> SimError {
        SimError::ServerError {
            status: 409,
            message: format!(r#"{{"code":{code},"message":"x"}}"#),
        }
    }

    #[test]
    fn claim_finality_follows_the_service_codes() {
        let cases = [
            (server(3003), 1, true, "already claimed"),
            (server(3002), 1, true, "not this player's cube burn"),
            (server(3001), 1, false, "block not found yet: retry"),
            (server(3001), 3, true, "block still not found after 3 tries"),
            (server(5002), 9, false, "engine unreachable: transient"),
            (
                SimError::ServerError { status: 502, message: "bad gateway".into() },
                9,
                false,
                "no code: transient",
            ),
        ];
        for (err, attempts, expected, label) in cases {
            let got = claim_is_final(&err, attempts);
            println!("{label}: attempts={attempts} → final={got}");
            assert_eq!(got, expected, "{label}");
        }
        println!(
            "3003 on first try → credited before? {} ; 3003 on retry → {}",
            claim_was_already_credited(&server(3003), 1),
            claim_was_already_credited(&server(3003), 2)
        );
        assert!(!claim_was_already_credited(&server(3003), 1), "a fresh duplicate is a client bug");
        assert!(claim_was_already_credited(&server(3003), 2), "the unread first send credited it");
    }

    #[test]
    fn claim_response_matches_the_service_wire_format() {
        // Corps réel de `POST /v1/players/{a}/burns` (e2e edenite_e2e, 2026-12-19).
        let body = r#"{"block_id":"275b","credited":"0.01287049","cubes":["1240a475","21f1f507","66de2026"],"ignored":[],"player":"8e1m7"}"#;
        let r: ClaimBurnResponse = serde_json::from_str(body).expect("decodes");
        println!("claim response → {} cubes, credited {}", r.cubes.len(), r.credited);
        assert_eq!(r.cubes.len(), 3);
        assert_eq!(r.credited, serde_json::json!("0.01287049"));
    }
}
