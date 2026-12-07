# Project: `sheet` — a tiny spreadsheet engine

Build a pure-Python (3.11, standard library only) package named `sheet` in the current directory:
`sheet/__init__.py` plus any other modules you like, and `sheet/__main__.py` for the CLI.

## API

```python
from sheet import Sheet

s = Sheet()
s.set("A1", "10")          # raw input is always a string
s.set("A2", "=A1*2+1")
s.get("A2")                # -> 21
s.raw("A2")                # -> "=A1*2+1"
s.delete("A1")             # same as setting it to ""
s.get("A2")                # -> 1   (empty cell counts as 0)
s.cells()                  # -> sorted list of non-empty cell names, e.g. ["A2"]
s.to_json()                # -> str
Sheet.from_json(text)      # -> Sheet with the same raw contents
```

- Cell names: one or two letters then a row number from 1 to 9999 (`A1`, `zz9999`). Case-insensitive;
  `cells()` returns upper case. `set`/`get`/`raw`/`delete` raise `ValueError` for an invalid name.
- `get` returns an `int` or `float` for numbers, a `str` for text, `""` for an empty cell, and for errors the
  error string (below). Results that are whole numbers are returned as `int` (`=1/2*4` → `2`); other
  numbers as `float`.
- `get` must always reflect the current contents of every cell it depends on.

## Raw input

- `""` → empty cell.
- Text that parses as a number (`"42"`, `"-3.5"`, `"1e3"`, `" 7 "`) → that number.
- Starts with `=` → formula.
- Anything else → that text, unchanged.

## Formulas

- Numbers, cell references, string literals in double quotes (`"abc"`, no escapes needed).
- Operators, lowest to highest precedence:
  1. comparison `=  <>  <  >  <=  >=` → `1` for true, `0` for false (numbers compare as numbers, text as text,
     a number and text are never equal and `<` etc. between them is `#VALUE!`)
  2. `&` text concatenation (numbers are converted with the display format below)
  3. `+ -`
  4. `* /`
  5. `^` power (right-associative: `2^3^2` = 512)
  6. unary `-` and `+` — tightest of all, as in Excel: `-2^2` = 4, `2^-1` = 0.5
- Parentheses. Whitespace anywhere between tokens.
- Functions (case-insensitive names, comma-separated arguments, arguments may be ranges like `A1:B3` or any
  expression):
  - `SUM`, `AVG`, `MIN`, `MAX`, `COUNT`. Over ranges they skip empty and text cells; `COUNT` counts numbers
    only. `AVG` of nothing is `#DIV/0!`; `MIN`/`MAX` of nothing is `0`.
  - `IF(cond, a, b)` — cond is true when it is a non-zero number. Only the chosen branch is evaluated (an
    error in the other branch does not matter).
  - `LEN(text)`, `UPPER(text)`, `LOWER(text)`, `ROUND(x, digits)` (round half away from zero), `ABS(x)`.
- A range `A1:B3` is the rectangle between the two corners in either order. A range is only allowed as a
  function argument; anywhere else it is `#VALUE!`.
- In arithmetic, an empty cell is `0`; text in arithmetic is `#VALUE!`. In `&`, an empty cell is `""`.

## Errors

Error values are these strings: `#DIV/0!`, `#VALUE!`, `#REF!`, `#NAME?`, `#CYCLE!`, `#PARSE!`.

- `#PARSE!` — the formula does not parse.
- `#NAME?` — unknown function, or wrong number of arguments.
- `#REF!` — a reference to a cell name that is out of range (e.g. `A0`, `A10000`, `AAA1`).
- `#DIV/0!` — division by zero.
- `#CYCLE!` — every cell that is part of a reference cycle (directly or indirectly through other cycle members)
  evaluates to `#CYCLE!`. A cell that merely depends on a cycle gets `#CYCLE!` by propagation.
- Errors propagate: any operation or function receiving an error returns that error (the first one in
  left-to-right evaluation order), except `IF`'s unchosen branch. Functions over ranges propagate an error
  found in the range.

## Display format

`sheet.format_value(v)` returns a string: `int` → decimal digits; `float` → up to 10 significant digits with no
trailing zeros and no trailing `.` (`0.1+0.2` → `0.3`, `1/3` → `0.3333333333`); text and errors as-is.

## CLI

- `python -m sheet eval FILE.csv` — each CSV field is a cell's raw input (row 1 is row 1, column 1 is `A`).
  Print the evaluated grid as CSV (same shape as the input, values via `format_value`) to stdout.
- `python -m sheet get FILE.csv CELL` — print one evaluated value.
- Exit code 0 on success; 2 with a message on stderr for a missing file or bad arguments.

## Performance

- A chain of 5,000 cells each referring to the previous one (`A2 = A1+1`, …) must evaluate without hitting
  Python's recursion limit, and changing `A1` then reading the last cell must take well under a second.
- About 20,000 independent numeric cells plus a `SUM` over all of them must evaluate in under 2 seconds.
