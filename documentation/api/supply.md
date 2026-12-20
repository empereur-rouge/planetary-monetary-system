# 📊 Supply API

> Endpoints pour les statistiques économiques

---

## GET `/v1/supply`

Récupère l'offre en circulation de tokens PMS.

### Response

```json
{
  "circulating_supply": "1000000.00000000",
  "total_minted": "1500000.00000000",
  "total_burned": "500000.00000000",
  "last_update_ts": 1706000000000
}
```

| Champ | Description |
|-------|-------------|
| `circulating_supply` | Tokens actuellement en circulation |
| `total_minted` | Total des tokens émis depuis Genesis |
| `total_burned` | Total des tokens brûlés (frais, burns) |
| `last_update_ts` | Timestamp de la dernière mise à jour |

### Exemple

```bash
curl -k https://localhost:8443/v1/supply
```

---

## GET `/v1/fee_pool`

Récupère le status du pool de frais en attente de distribution.

> 💡 Les frais sont accumulés dans le pool et distribués lors des Milestones.

### Response

```json
{
  "total_fees": "123.45678900",
  "tx_count": 1500,
  "num_contributors": 2
}
```

| Champ | Description |
|-------|-------------|
| `total_fees` | Frais (PMS natif) accumulés depuis la dernière distribution, sur le ledger courant |
| `tx_count` | Nombre de frais accumulés depuis |
| `num_contributors` | Nombre de nœuds qui ont produit ces blocs |

> 0.36.0 : `total_burn_refunds` et `burn_refund_count` ont disparu avec les
> remboursements de burn (les gains de jeu passent par [[game]] /
> `GameSettle`).

### Exemple

```bash
curl -k https://localhost:8443/v1/fee_pool
```

---

## 💰 Distribution des frais

Les frais sont distribués selon la configuration :

| Destinataire | Pourcentage |
|--------------|-------------|
| Nœuds validateurs | Variable (configuré) |
| Treasury | Variable (configuré) |
| Burn permanent | Variable (configuré) |

> 📝 La distribution est déclenchée automatiquement lors des Milestones ou manuellement via `/admin/distribute_fees`.
