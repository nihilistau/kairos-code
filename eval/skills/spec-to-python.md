---
name: spec-to-python
description: Building a Python package and CLI from a written spec that hidden tests will check
---
# Building a Python package from a spec

Hidden tests check the spec to the character. These are the ways such builds have failed, and what to do.

## Do
1. Before writing code, list every rule in the spec as one line each in `NOTES.md`: every exact string
   (error messages, output formats), every return type, every exit code, every number in a limit.
2. Write `tests/test_spec.py` first, one test per line of that list, copying the spec's examples exactly.
   Run `python -m pytest -q` after each module, not at the end.
3. Types: when the spec names a type (`int`, `Decimal`, `str`), assert it with `isinstance` in a test. A
   whole-number result returned as `10.0` or a `float` where `Decimal` is asked for fails hidden tests.
4. Exact text: compare whole strings in tests, including spaces, alignment width, separators and the final
   newline. Print with one `print` per line of the format; check the CLI with `subprocess.run` and compare
   `stdout`, `stderr` and `returncode` separately.
5. Errors: raise the exact message the spec gives, with the line or position it asks for. When the spec says
   which error comes first, write a test with two problems in one input.
6. Speed: if the spec gives a size and a time, write that test early with the full size. If it is slow,
   look for work repeated per item (re-sorting, re-scanning a list, string building in a loop) and fix
   that; do not time it again with a longer timeout.
7. Last step: read the spec top to bottom once more and tick each line against a test that passes.

## Avoid
- Guessing a format the spec shows in an example: copy the example into a test instead.
- Catching every exception around the CLI: unexpected errors must not turn into exit code 0.
- Changing behaviour that tests already cover in order to fix a new case, without running all tests after.
- Running one long command again after it timed out: start it with `background: true`, or make the input
  smaller.
