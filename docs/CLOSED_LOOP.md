# The `closed_loop` launch profile

This page describes what the PMS engine does when a network runs under the
`closed_loop` launch profile. It describes software behaviour only. It is not a
promise about any particular network, and it makes no statement about how any
law applies to PMS. To know which profile a network actually runs, read
`launch_profile` in its `GET /v1/config` (see [How to check](#how-to-check)).

The engine checks this page in its test suite: a test fails if a profile switch
is missing from the table below, or if the page uses words that describe PMS as
something to buy for gain.

## In one paragraph

Under `closed_loop`, PMS units can be held and sent between wallets on the
network, and items can be sold for PMS. Nothing connects the units to anything
outside the network: the operator cannot create units against real money, no
code pays units out as real money or moves them to another chain, there is no
market price between two currencies, holding units earns nothing, and there
are no votes that bind the operator or that count holdings. The engine enforces
these rules when it accepts a block, so they hold for blocks from every source:
the HTTP API, raw blocks sent to `/submit/block`, and blocks received from peer
nodes.

## What you can do

- Hold PMS and other assets in a wallet.
- Send them to another wallet on the same network, within the network's
  transfer limits (see [Transfer limits](#transfer-limits)).
- Buy and sell **items** (semi-fungible classes, NFTs) for PMS on the
  marketplace, with the creator's royalty.
- Move assets between the ledgers of the same engine (for example from the
  `eden` ledger to `main`) through the internal bridge.
- Convert a game token into PMS, if the operator has registered a conversion
  contract for that token. The rate is a fixed number written in that contract.
  It does not follow supply or demand, and every conversion counts against the
  emission budget (see [How much PMS can exist](#how-much-pms-can-exist)).
  Changing the rate means registering a new contract; that step does not yet
  wait for a governance notice period.

## What the engine refuses

| What | How it is refused | Error code |
|---|---|---|
| Creating PMS against a real-money payment (the on-ramp) | `POST /admin/onramp` is refused, and the engine rejects any block that mints PMS on the on-ramp path | `3073` |
| Paying a balance out as real money | No payload, route or task does this. Every block payload type is classified in code as staying in its ledger or moving to another ledger of the same engine; a new payload type does not compile until it is classified | — |
| Sending value to another chain | A bridge transfer must name another ledger registered in this engine; any other destination is rejected when the block is checked | rejected block |
| A market price between two currencies | A marketplace sale may only sell an item. Selling a fungible token for PMS is refused at the route and when the block is checked | `3073` |
| Automated price pools | The `market_pools` switch is forbidden (no such code exists yet) | `3073` |
| Paying holders for holding | The `holder_rewards` switch is forbidden. Holding fees (demurrage) are off unless an asset's creator turns them on for that asset | `3073` |
| Votes that bind the operator, or votes weighted by holdings | The `binding_votes` and `weighted_votes` switches are forbidden. No vote code exists; any future vote code must go through these switches | `3073` |
| The test faucet | Refused under `closed_loop` and on every production network | `3075` |
| Minting PMS outside the budget | Rejected when the block is checked (see below) | rejected block |

## The switches

Each feature that could connect PMS to the outside is a governed switch stored
in the network's own history (its DAG). The list of switches that `closed_loop`
forbids is a constant in the engine's code. Governance cannot change that list.

| Switch | What it controls | Under `closed_loop` |
|---|---|---|
| `fiat_onramp` | Creating PMS against a real-money payment | forbidden |
| `fungible_market` | Selling a fungible token for PMS on the marketplace | forbidden |
| `market_pools` | Automated price pools (not built) | forbidden |
| `holder_rewards` | Rewards for holding or locking units (not built) | forbidden |
| `binding_votes` | Votes whose outcome the operator must follow (not built) | forbidden |
| `weighted_votes` | Votes weighted by the voter's holdings (not built) | forbidden |
| `game_settlement` | Game payouts, created in signed batches under a fixed daily budget per asset (`GameSettle`) | allowed, after a 15-day notice |

A forbidden switch cannot be turned on while the profile is `closed_loop`, by
any path: an admin route, a governance proposal, a raw configuration block, or
a batch of changes that hides it among others. Turning a switch off takes
effect at once.

## How the profile stays in place

- **It lives in the network's history.** Entering `closed_loop` is a signed
  block in the DAG, visible in the public governance history. Every node reads
  the profile from there, not from its own configuration file.
- **Leaving takes 45 days of public notice.** Leaving `closed_loop` is a
  governance proposal of the highest tier. It is listed in the public
  `GET /v1/governance/pending` for 45 days before it can take effect. Entering
  the profile takes effect at once.
- **A configuration file cannot undo it.** At start-up, the engine compares
  the profile and switches written in its configuration file with the ones in
  the DAG. If they differ, the engine refuses to start, before it opens any
  network connection, and names the difference. A file that says `open` cannot
  take a `closed_loop` network out of the loop.
- **Raw configuration blocks only tighten.** A configuration block signed by
  the operator key and sent outside the governance process is accepted only if
  it makes the rules stricter. Anything else waits for its notice period.
- **Every ledger follows.** When the main ledger is under `closed_loop`, each
  other ledger of the engine is brought into `closed_loop` in its own history,
  at start-up, when a ledger is created, and whenever the main ledger's
  profile changes.

## How much PMS can exist

- **The starting amount is written once.** A new `closed_loop` network may
  declare a starting amount. It is recorded in the DAG when the network enters
  the profile and minted once, to the treasury. The engine rejects any other
  amount and any second starting mint.
- **New PMS comes from a budget.** After that, new PMS can only come from the
  emission budget of each period: the baseline emission, paid to the
  operator and the treasury (never to holders), and token conversions. The budget is a fixed share of the
  supply, capped by a governed ceiling. The engine counts every native mint
  against the budget when it checks the block.
- **Fees can only come back as far as they were destroyed.** Fee
  redistribution never mints more than the fees that were burned.
- **The other mint paths are closed.** Node rewards, the distribution of the
  stored fee pool to nodes, and native refund contracts are rejected under
  `closed_loop`.
- **Supply has a ceiling.** Native supply never exceeds the supply at the
  moment the network entered `closed_loop`, plus the budgeted emissions since.

## Who can read what

Under `closed_loop`, the network's data is not public.

| Data | Who can read it |
|---|---|
| Health checks, pending and past governance changes, the list of acceptors | anyone |
| The fingerprint of the latest signed liabilities commitment (no balance, total, holder count or asset) | anyone |
| Everything else that describes the network (supply, configuration, tokens, nodes) | holders of an API key |
| Raw blocks and transactions | the operator, and auditors the operator gives a `ledger_read` key |
| One address's balance, history and coins, and its inclusion proof | the operator, `ledger_read` keys, or an API key together with a fresh signature from the address's own key |

## Checking that your balance is counted

Each reserve snapshot carries a commitment signed by the operator's key:

- one Merkle sum tree per asset;
- its root;
- its total;
- its number of leaves.

Each balance is cut into two to four random parts, one leaf each, so no
amount inside a proof is anyone's real balance.

Each block is checked against this rule: an asset's total must equal the
supply of that asset in the same snapshot.

- `GET /v1/liabilities/latest` publishes only the block and a fingerprint of
  the latest commitment, to anyone. No wallet, balance, total or holder
  count is public.
- `GET /v1/wallet/{address}/liabilities/proof` gives the full commitment and
  the proof of each part of this address's balance. Reading it takes the
  same rights as reading the address's balance.

Checking a proof needs nothing but the proof and the operator's public key:

```
pms-liabilities-verify proof proof.json --coordinator <operator public key> \
  --latest latest.json --address <your address>
```

`latest.json` is the response of `GET /v1/liabilities/latest`. With it, the
proof must carry a commitment with exactly the published fingerprint.
Without it, the block in the proof is only the one the operator claims.

The check covers four things:

- the signature;
- the path from your balance to the root;
- that no amount on the path is negative;
- that all the parts are there and add up to your balance;
- that the address is yours.

Compare the fingerprint you get with the one others see: one commitment per
snapshot is what keeps the operator from showing different trees to
different people. The format is described in `docs/LIABILITIES_B5.md`.

Peer nodes only receive blocks if their node key is on the network's
allow-list and they prove they hold that key. An empty list means no peer at
all.

## Transfer limits

A network can set limits on transfers, written in its DAG and enforced when
each block is checked:

- a maximum amount per transfer, per asset;
- a maximum number of transfers per address per day;
- a waiting period before a newly credited address can send anything.

Lowering a limit takes effect at once. Raising or removing one waits 15 days.
The operator's own addresses, protocol fee addresses and registered acceptors
are exempt. The limits count addresses, not people: one person can hold many
addresses.

## What the profile does not change

- **There is one operator.** One key signs every block. The operator can still
  freeze, seize or reverse, as on any PMS network, and every such act is a
  signed block in the history.
- **Many routes are custodial.** On most write routes, the wallet's private
  key is sent to the server, which signs for the user.
- **The rules are enforced by the software the operator runs.** A node running
  a modified build could ignore them. Other nodes that check the same history
  with an unmodified build reject the blocks that break the rules.
- **Data is private, so checking needs access.** Under `closed_loop`, outsiders
  cannot replay the history themselves. Checking is done by the operator and
  by auditors with a `ledger_read` key. A published proof of total balances is
  planned but not built.

## How to check

```bash
# Profile and switches (API key required under closed_loop)
curl -H "X-API-Key: $KEY" https://<node>/v1/config | jq '{launch_profile, features, transfer_limits}'

# Governance history and pending changes (public)
curl https://<node>/v1/governance/history
curl https://<node>/v1/governance/pending
```

`launch_profile` must read `"closed_loop"`, and every forbidden switch in
`features` must read `false`. A pending `SetLaunchProfile` or `SetFeature`
proposal in `/v1/governance/pending` is a change announced in advance.

## Where it lives in the code

| Part | File |
|---|---|
| Profile, switches, the forbidden list | `crates/pms-config/src/launch.rs` |
| The rule that no forbidden switch can be on | `crates/pms-config/src/runtime.rs` (`RuntimeConfig::apply_update`) |
| Start-up check and adoption | `crates/pms-server/src/api/launch_guard.rs`, `bin/src/main.rs` |
| Emission rule at block check | `crates/pms-core/src/net_adapter/native_emission.rs` |
| Read classes | `crates/pms-server/src/api/read_gate.rs` |
| Transfer limits | `crates/pms-core/src/net_adapter/transfer_limits.rs` |
| This page's checks | `crates/pms-config/tests/closed_loop_doc.rs` |

Operator documentation, in French: `documentation/features/launch-profile.md`,
`documentation/features/transfer-limits.md`,
`documentation/features/budget-emission.md`.
