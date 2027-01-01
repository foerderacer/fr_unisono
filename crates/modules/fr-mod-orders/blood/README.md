# bestell_core (Blood)

Pure-Blood domain core for FR Unisono's Bestellungen (Orders) module. It has no host
capabilities (`caps: []`), no FFI and no `unsafe`: persistence and IPC live in the Rust adapter
`fr-mod-orders`, while all order rules live here.

## What lives here

- `types.blood` — wire/domain records (`Order`, `StandardOrder`, `ResortInput`, `AccountInput`,
  summaries) and the uniform `Response`/`Problem` JSON envelope.
- `order.blood` — normalization/validation, ISO calendar-date checks, derived status precedence
  (`Received > Paid > Ordered > Approved > Rejected > Open`), lifecycle transitions
  (`approve`, `reject`, `mark_ordered`, `mark_paid`, `mark_received`) and standard-order
  template validation.
- `summary.blood` — order numbering (`next_number`), dashboard/budget/account aggregation
  (`summarize`) and RFC 4180 CSV export with formula-injection neutralization (`export_csv`).
- `api.blood` — JSON request dispatch and the C ABI:
  - `bestell_abi_version() -> u64` (`1`)
  - `bestell_call(request: [u8], out: [u8]) -> u64` — two-pass JSON-in/JSON-out; call with an
    empty `out` slice to get the required byte count, then call again with a buffer of that size.
    Invalid UTF-8 or malformed JSON returns a structured `{ "ok": false, "error": ... }` envelope
    instead of trapping.
- `*_tests.blood` — unit tests run with `blood test --engine vm`.

## Operations

Request JSON is `{ "op": "...", ... }`:

| Op | Request fields | Response payload |
|---|---|---|
| `validate_order` | `order` | `order` (normalized, refreshed `status`) |
| `validate_template` | `template` | `template` |
| `next_number` | `numbers: [str]` | `number` |
| `transition` | `order`, `action`, `actor`, `date`, optional `reason`, `order_type`, `amount_cents`, `iban`, `payment_reference`, `invoice_number`, `company_name`, `account_id`, `storage_location` | `order` |
| `summarize` | `orders`, `resorts`, `accounts` | `summary` |
| `export_csv` | `orders` | `csv` |

Errors use `code` (`invalid_input`, `invalid_transition`, `unknown_action`, `invalid_request`,
`unknown_op`), a friendly `message` and an optional `field`.

## Commands

Pinned toolchain: **Blood 0.0.30** (`toolchain: "0.0.30"` in `package.blood`).

```sh
blood check
blood lint
blood test --engine vm
blood build bestell_core --emit cdylib --emit-header bestell_core.h -o bestell_core
```

Use `blood test --engine vm` on machines without Clang 16+. The Rust adapter's `build.rs` runs
the native `cdylib` build and needs Clang/LLVM (Windows also needs MSVC Build Tools + Windows
SDK).
