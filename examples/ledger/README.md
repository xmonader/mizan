# ledger: a payments service whose money rules are proved

Accounts, transfers, holds (reserve, capture, release) and refunds in EUR, USD and GBP, as an
HTTP service that stores to a file. The rules about money are not only tested: `mizan prove`
checks them for every possible sequence of requests, and it is the same source that is compiled
and run.

## What is different here

In most languages a rule like "no account goes below its limit" lives in code, in tests that
try some inputs, and perhaps in a separate model in another tool. In Mizan the rule is written
next to the code and the compiler's prover checks the code against it.

This is the only function in the service that changes a balance (`src/core/books.mz`):

```mizan fragment
fn post(inout xs: List[Account], from: Int, to: Int, money: Int, dheld: Int)
  requires can_post(xs, from: from, to: to, money: money, dheld: dheld)
  requires -MAX_MONEY <= dheld and dheld <= MAX_MONEY
  ensures posted(old(xs), after: xs, from: from, to: to, money: money, dheld: dheld)
{
  let source = xs[from]
  let target = xs[to]
  xs[from] = source with { balance: source.balance - money, held: source.held + dheld }
  xs[to] = target with { balance: target.balance + money }
}
```

`requires` is what a caller must have established, `ensures` what the function guarantees,
`old(xs)` the list as it was. An `Account` carries `invariant balance - held >= -limit`, so the
prover must show, at the two lines that build the new accounts, that the limit still holds and
that no addition leaves the range of a 64-bit integer. Nothing of this is checked while the
service runs: it has already been shown for all inputs.

### A failing proof

Delete the overdraft check, the one line

```mizan fragment
if source.balance - money - (source.held + dheld) < -source.limit { return Some(InsufficientFunds) }
```

and `mizan prove` answers:

```
error[M0906]: postcondition of `post_refusal` may not hold:
              ensures `result.is_some() or can_post(xs, from: from, to: to, money: money, dheld: dheld)`
  --> src/core/books.mz:149:11
    = note: counterexample: xs = [Account(currency: GBP, limit: 2446, balance: 2997, held: 699),
              Account(currency: GBP, limit: 25906, balance: -6771, held: 678)],
              from = 1, to = 0, money = 0, dheld = 18458, ..., result = None
```

That is: account 1 may go down to -25906, stands at -6771 with 678 already reserved, and the
code without the check lets a further 18458 be reserved. -6771 - 678 - 18458 = -25907, one below
the limit. A test would have had to guess that number.

`planted.mz` does this for eleven mistakes (a missing check, a wrong sign, an amount that can
overflow, a hold that can be captured twice, a retry that pays twice, and others) and fails if
the prover accepts any of them. For seven it shows values that break the rule. For four, all
rules about whole lists, it refuses with "could not decide" and no values.

```
mizan run planted.mz            # from this directory
```

## Run it

```
mizan build . --release -o ledger
LEDGER_KEYS=shop:some-secret-of-16-chars-or-more ./ledger serve 8080 ledger.db
./ledger audit ledger.db        # offline: replay the journal and compare with what is stored
```

The service listens on 127.0.0.1 only and speaks plain HTTP; put a TLS proxy in front of it.
Every request needs `Authorization: Bearer <secret>`. Every `POST` needs an `Idempotency-Key`
(1 to 128 letters, digits, `-_.:`). Amounts are whole numbers of the smallest unit (cents).

| request | body |
|---|---|
| `POST /accounts` | `{"currency":"EUR","limit":0}`: `limit` is how far below zero it may go |
| `POST /transfers` | `{"from":0,"to":1,"amount":250}` |
| `POST /holds` | the same: reserve the amount |
| `POST /holds/:id/capture`, `POST /holds/:id/release` | none |
| `POST /refunds` | `{"payment":0,"amount":100}` |
| `GET /accounts/:id` | |
| `GET /accounts/:id/history?from=0&limit=20` | `next` is the `from` of the following page |
| `GET /audit` | recomputes everything from the journal |

A carried out request answers 201 with the journal line and the id of what it made. The same
request sent again answers 200 with `idempotent-replayed: true` and changes nothing. The same
key with another request answers 409. A refusal answers 404 or 422 and is not written down, so
the same key may be tried again.

Money comes into the system through an account with a limit (a "bank" account that goes
negative), so the balances of each currency always add up to zero.

## What is proved, tested and trusted

### Proved by `mizan prove` (the modules in `src/core`)

- **The money adds up.** In each currency all balances add up to zero after any sequence of
  requests (`theorems.any_requests`, `theorems.money_adds_up`).
- **No account goes below its limit**, also counting reserved money; an account with limit 0
  never goes below zero (`invariant` of `Account`, `theorems.no_account_below_limit`).
- **A refused request changes nothing**, nor does a repeat or a conflicting one (the `ensures`
  of `ledger.apply`).
- **No arithmetic overflow** anywhere in `src/core`, whatever numbers a client sends.
- **A request id is carried out at most once**, also when it comes again after any number of
  other requests (`theorems.retry_changes_nothing`).
- **Replaying the journal gives the stored books** and carries out every line
  (`theorems.replay_gives_the_books`). The theorem is about a loop over `apply` written in the
  theorem; `ledger.replay`, which the service runs, is the same loop, but that the two are the
  same is seen by reading them.
- A captured or released hold cannot be used again, and refunds never exceed the payment.

### Only tested

- That what an account has reserved equals the sum of its open holds. The audit checks it; no
  theorem says it.
- Everything outside `src/core`: the HTTP API, the byte format, the store, the writer.
  Arithmetic there is checked at run time (an overflow stops the request, it does not wrap).
- What `attack/` does to the running service, see below.

### Trusted

- Z3, Mizan's prover, compiler and runtime.
- `pkg/kv`: that a committed transaction is on disk and whole after a crash (and the disk
  itself). `pkg/web` and the standard library's HTTP server.
- That the shell changes the ledger only through `apply`. The fields of `Ledger` are public and
  contracts that mention ghost functions are not checked at run time, so code outside `core`
  that wrote to `ledger.books` would not be stopped. `writer.mz` is the only place that holds
  the ledger.

## How it is put together

```
src/core/books.mz      accounts, holds, payments and the six commands      proved
src/core/ledger.mz     journal and request ids around them: apply, replay  proved
src/core/theorems.mz   statements about whole histories, never called      proved
src/core/proofs.mz     helper lemmas                                       proved
src/core/audit.mz      totals and reservations, for the audit              proved (no overflow)
src/api.mz             HTTP, keys, parsing            tested
src/writer.mz          the one writer                 tested
src/store.mz, codec.mz, audit.mz, main.mz             tested
```

One task owns the ledger. Requests reach it over a channel; it applies all that are waiting (up
to 256), writes their journal lines, accounts and request ids in one `pkg/kv` transaction, and
answers only after the commit. The shell moves values between bytes and the core's types and
does no money arithmetic.

## Attacks

```
mizan build attack --release -o attack-ledger
./attack-ledger ./ledger some-directory
```

It starts the service and attacks it; after each attack the audit must pass and every confirmed
transfer must be in the journal exactly once.

- 5,000 transfers from 64 tasks between 4 accounts, every seventh sent again and contradicted
- 200 simultaneous withdrawals of 10 from a balance of 100: exactly 10 go through
- 31 malformed or hostile requests and 10 bad byte streams
- amounts and balances at their limits
- `kill -9` eight times during the load, restart, resend: nothing lost, nothing twice
- a balance and a journal line changed in the file behind the service's back: the audit
  reports it and the service refuses to start

`kill -9` shows that a crashed process loses nothing it confirmed. It does not show what a power
cut does.

## Measurements

100,000 transfers between 100 accounts, on a shared 6-core (12-thread) i7-8700 with one NVMe
disk, load average between 5 and 30 from other work while measuring. Every answered request is
committed to disk first. For comparison, the same API, rules and store layout written in Go on
the standard library and bbolt (not part of this repository). One benchmark run each:

| | Mizan | Go + bbolt |
|---|---|---|
| 1 client, one commit per request: rate, median, p99 | 236/s, 3.8 ms, 8.6 ms | 337/s, 2.6 ms, 7.1 ms |
| 64 clients, one commit per request | 226/s, 273 ms, 814 ms | 314/s, 177 ms, 402 ms |
| 64 clients, grouped commits | 3,527/s, 17 ms, 34 ms | 2,857/s, 21 ms, 37 ms |
| 256 clients, grouped commits | 6,404/s, 34 ms, 95 ms | 4,991/s, 51 ms, 118 ms |
| 100,000 transfers, 64 clients | 3,097/s, 19 ms, 43 ms | 1,812/s, 33 ms, 76 ms |
| start with 100,100 journal lines (load and audit) | 0.43 to 0.47 s | 0.24 to 0.63 s |
| `GET /audit` at that size | 0.47 s | 0.34 s |
| memory at that size | 120 MB | 102 MB |
| store file | 21 MB | 50 MB |

Do not read the throughput rows as one being faster: over several runs that day, grouped commits
gave 3,100 to 4,000/s (Mizan) and 2,500 to 4,900/s (Go) at 64 clients, and 6,000 to 7,000/s and
5,000 to 10,000/s at 256. With 256 clients connecting at once a few first requests of Mizan's
server wait up to a second, because its listen backlog is 128.

Proving `src/core` from scratch: 694 obligations, 47 s (90 s of processor time), 790 MB.
Results are cached, so later runs only prove what changed.

Lines without blanks and comments: 279 of core code that runs, 643 of contracts, ghost
functions, lemmas and theorems about it, 741 of shell. The Go service is 602 lines; it has the
rules and no proof of them.

Two faults found by measuring, both now fixed, are worth knowing about when writing such a
service. A postcondition that is checked at run time and mentions `old(...)` copied the whole
ledger on every request: that made the service quadratic (20 s instead of 22 ms per 5,000
requests at 40,000 lines). And tasks are not preempted: the writer, whose queue was never empty,
kept other tasks of its thread waiting for more than 10 s until it was made to pause between
batches.

## Limits

- The whole ledger is in memory and is rebuilt from the journal at start.
- One journal: no sharding, no replication.
- API keys are read from the environment; all keys may do everything.
