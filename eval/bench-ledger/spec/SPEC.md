# Project: `ledger` — a plain-text double-entry journal

Build a pure-Python (3.11, standard library only) package named `ledger` in the current directory:
`ledger/__init__.py` plus any other modules you like, and `ledger/__main__.py` for the CLI.

## API

```python
from decimal import Decimal
from ledger import Journal, LedgerError, format_amount

j = Journal.parse(text)            # raises LedgerError
j = Journal()                      # empty
j.add("2024-01-05", "Grocer", [("Expenses:Food", "42.50"), ("Assets:Bank", None)])
j.transactions                     # list of transactions, sorted by date
t = j.transactions[0]
t.date                             # datetime.date
t.payee                            # str
t.postings                         # list of (account, amount) tuples: (str, Decimal), in file order
j.accounts()                       # sorted list of account names that have postings
j.balance("Assets")                # Decimal
j.balance("Assets", until="2024-01-31")
j.register("Assets:Bank")          # list of (date, payee, amount, running_total)
j.monthly("Expenses")              # dict "YYYY-MM" -> Decimal
j.report()                         # str
j.to_text()                        # str
```

## Journal text

```
; a comment
2024-01-05 Grocery store
    Expenses:Food      42.50
    Assets:Bank

2024-01-06 Salary
    Assets:Bank      1000
    Income:Job      -1000
```

- A line whose first non-blank character is `;` or `#` is a comment and is ignored everywhere. Blank lines
  are ignored. Lines may end in `\n` or `\r\n`.
- A transaction starts with a header line that begins in column 1: `DATE PAYEE`. The date is `YYYY-MM-DD`
  and must be a real calendar date. The payee is the rest of the line with surrounding whitespace removed
  and must not be empty.
- The lines that follow and start with a space or tab are its postings: `ACCOUNT` or `ACCOUNT AMOUNT`,
  separated by whitespace. A transaction ends at the next header or the end of the text.
- An account is segments joined by `:`. Each segment is one or more letters, digits, `_` or `-`. The first
  segment must be one of `Assets`, `Liabilities`, `Equity`, `Income`, `Expenses` (exactly this spelling).
- An amount is an optional `-`, digits, and optionally `.` followed by one or two digits (`5`, `-5.5`,
  `0.05`). Nothing else is an amount (`+5`, `1,000`, `5.`, `.5`, `1.234`, `1e3` are invalid).
- At most one posting in a transaction may leave its amount out; it gets whatever makes the transaction
  sum to zero. A transaction needs at least two postings, and its amounts must sum to exactly zero.
- All arithmetic is exact (`decimal.Decimal`), never float.

## Errors

`LedgerError` is an exception with `.line` (1-based line number in the parsed text) and `.message`;
`str(e)` is `line N: MESSAGE`. `parse` raises for the first problem in the text, checking each line in
order and a transaction's own rules when it ends. Messages, exactly:

| message | when | line |
|---|---|---|
| `invalid date` | header date malformed or not a real date | the header |
| `missing payee` | header has a date and nothing else | the header |
| `posting outside transaction` | an indented line before any header | that line |
| `invalid account` | account breaks the rules above | the posting |
| `invalid amount` | amount breaks the rules above, or there are more than two fields | the posting |
| `more than one missing amount` | a second posting without an amount | that second posting |
| `too few postings` | fewer than two postings | the header |
| `unbalanced transaction` | amounts given for all postings and the sum is not zero | the header |

A non-indented line that is not a comment is a header, so `hello` is `invalid date`. `Journal.add` applies
the same rules to one transaction (date as `YYYY-MM-DD` string or `datetime.date`; amounts as `str`,
`int`, `Decimal` or `None`) and raises `LedgerError` with `.line` 0. A failed `add` or `parse` changes
nothing.

## Queries

- `transactions` is sorted by date; transactions with the same date keep the order they were added or
  appeared in the text.
- `balance(account, until=None)`: the sum of postings to that account and all accounts below it
  (`Assets` covers `Assets:Bank` and `Assets:Bank:Savings`, but not `AssetsX`). `until` (a `YYYY-MM-DD`
  string or a date) keeps transactions on or before that day. An account with no postings is `Decimal("0")`.
- `register(account)`: one tuple per posting to that account or below, in transaction order:
  `(date, payee, amount, running_total)`.
- `monthly(account)`: for each month with at least one posting to that account or below, `"YYYY-MM"` →
  the month's sum. Keys in ascending order.
- `format_amount(d)`: two decimals with thousands separators: `1234.5` → `"1,234.50"`, `-0.05` →
  `"-0.05"`, zero is `"0.00"` (never `-0.00`).
- `report()`: one line for every account with postings and every ancestor of one (`Assets:Bank:Savings`
  gives `Assets`, `Assets:Bank`, `Assets:Bank:Savings`), in sorted order of the full name, skipping lines
  whose balance is zero. Each line is the balance from `format_amount` right-aligned to 12 characters, two
  spaces, two more spaces per level below the top, then the last segment. Then a line of 12 `-`, then the
  sum of the top-level balances right-aligned to 12. Lines are joined with `\n`, no trailing newline (an
  empty journal's report is just those last two lines):

```
    1,957.50  Assets
    1,957.50    Bank
       42.50  Expenses
       42.50    Food
   -2,000.00  Income
   -2,000.00    Job
------------
        0.00
```

- `to_text()`: the canonical text. Transactions in `transactions` order, separated by one blank line; a
  header `DATE PAYEE`; each posting as four spaces, the account, two spaces, and the amount with exactly
  two decimals and no thousands separators (every amount written out). Ends with one `\n`; an empty
  journal is `""`. `Journal.parse(j.to_text())` gives an equal journal.

## CLI

- `python -m ledger check FILE` → prints `ok` and exits 0; on a `LedgerError` prints `line N: MESSAGE` to
  stderr and exits 1.
- `python -m ledger balance FILE` → prints `report()`. `python -m ledger balance FILE ACCOUNT` → prints
  `format_amount(balance(ACCOUNT))`.
- `python -m ledger register FILE ACCOUNT` → one line per register row: date, payee, amount, running total,
  separated by tabs, amounts through `format_amount`.
- A file that cannot be read: a message on stderr, exit 2. A `LedgerError` in any command: as for `check`.

## Speed

Parsing a journal of 20,000 transactions and asking for `balance("Assets")` takes under 3 seconds.
