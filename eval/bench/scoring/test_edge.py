"""Edge cases for the `sheet` benchmark: a second hidden suite, scored apart from test_hidden.py so the 75-test
score stays comparable with earlier runs. Every case follows from SPEC.md; readings the spec leaves open (a cycle
through IF's unchosen branch, LEN of a number, comparison chains) are left out."""

import csv
import io
import json
import os
import subprocess
import sys
import time

import pytest

from sheet import Sheet, format_value


def ev(formula, **cells):
    s = Sheet()
    for k, v in cells.items():
        s.set(k, v)
    s.set("Z99", formula)
    return s.get("Z99")


def is_value(v):
    return type(v) in (int, float, str)


# ---------- raw input ----------

def test_text_is_kept_unchanged():
    s = Sheet()
    s.set("A1", "  hello ")
    s.set("A2", " =1+1")  # does not start with "=": text
    assert s.get("A1") == "  hello "
    assert s.get("A2") == " =1+1"


def test_number_text_in_a_cell_is_a_number():
    assert ev("=A1+1", A1=" 12 ") == 13
    assert ev("=A1*2", A1="1e3") == 2000


def test_string_literal_is_text_even_if_numeric():
    assert ev('="10"+1') == "#VALUE!"


def test_edge_names():
    s = Sheet()
    s.set("zz9999", "1")
    s.set("Zz1", "2")
    assert s.cells() == ["ZZ1", "ZZ9999"]
    for bad in ["ZZ10000", "A 1", "AA"]:
        with pytest.raises(ValueError):
            s.set(bad, "1")


def test_set_empty_removes_from_cells():
    s = Sheet()
    s.set("A1", "1"); s.set("A2", "2")
    s.set("A1", "")
    assert s.cells() == ["A2"]


# ---------- numbers ----------

@pytest.mark.parametrize("f,want", [
    ("=0.5*4", 2), ("=SUM(0.5,0.5)", 1), ("=AVG(2,4)", 3), ("=ROUND(2.567,1)", 2.6), ("=AVG(1,2)", 1.5),
    ("=-2^-2", 0.25), ("=2*-3", -6), ("=10-2*3^2", -8),
])
def test_number_results(f, want):
    got = ev(f)
    assert got == pytest.approx(want)
    assert type(got) is type(want), f"{f} -> {got!r}"


@pytest.mark.parametrize("f,want", [
    ("=ROUND(1250,-2)", 1300), ("=ROUND(-1250,-2)", -1300), ("=ROUND(1249,-2)", 1200),
    ("=ROUND(15,-1)", 20),
])
def test_round_negative_digits(f, want):
    got = ev(f)
    assert got == want and type(got) is int, f"{f} -> {got!r}"


@pytest.mark.parametrize("f", ["=(-8)^(1/3)", "=10.0^400", "=2^0.5", "=(-1)^0.5", "=1e308*10"])
def test_odd_powers_give_a_value(f):
    got = ev(f)
    assert is_value(got), f"{f} -> {got!r}"


def test_unary_on_text_and_empty():
    assert ev('=-"a"') == "#VALUE!"
    assert ev("=-A1") == 0
    assert ev("=-A1", A1="x") == "#VALUE!"


# ---------- text ----------

@pytest.mark.parametrize("f,want", [
    ('=A1&B1', ""), ('=2.50&""', "2.5"), ('=10/4&"x"', "2.5x"), ('=1300&""', "1300"),
    ('="a"&1=1', 0),  # & binds tighter than =: ("a"&1)=1, text vs number
])
def test_concat_edges(f, want):
    assert ev(f) == want


def test_function_names_and_spacing():
    assert ev("=Sum(1,2)") == 3
    assert ev("= SUM ( 1 , 2 ) ") == 3
    assert ev("=sum(a1:a2)", A1="1", A2="2") == 3


@pytest.mark.parametrize("f", ["=LEN()", "=ROUND(1)", "=IF(1,2,3,4)", "=FOO()", "=UPPER(\"a\",\"b\")"])
def test_wrong_arity(f):
    assert ev(f) == "#NAME?"


# ---------- ranges ----------

def test_anti_diagonal_corners():
    cells = dict(A1="1", B1="2", A2="3", B2="4")
    assert ev("=SUM(A2:B1)", **cells) == 10
    assert ev("=SUM(B1:A2)", **cells) == 10


def test_range_skips_text_counts_numeric_text():
    cells = dict(A1="5", A2="x", A3=" 7 ", A4="")
    assert ev("=SUM(A1:A4)", **cells) == 12
    assert ev("=COUNT(A1:A4)", **cells) == 2
    assert ev("=MAX(A1:A4)", **cells) == 7


def test_range_with_out_of_range_corner():
    assert ev("=SUM(A1:A10000)") == "#REF!"


def test_range_sees_formula_cells():
    cells = dict(A1="=2*3", A2='="x"', A3="=1/0")
    assert ev("=SUM(A1:A2)", **cells) == 6
    assert ev("=SUM(A1:A3)", **cells) == "#DIV/0!"


# ---------- errors ----------

@pytest.mark.parametrize("f", ["=1+*2", "=SUM(1,)", "=SUM(1", '="a"&', "=1..2", "=()", "=SUM(,1)", "=1 +"])
def test_parse_errors(f):
    assert ev(f) == "#PARSE!"


def test_left_to_right_errors():
    assert ev("=A1+B1", A1="=FOO(1)", B1="=1/0") == "#NAME?"
    assert ev("=B1+A1", A1="=FOO(1)", B1="=1/0") == "#DIV/0!"
    assert ev("=SUM(1/0,A1)", A1="=FOO(1)") == "#DIV/0!"
    assert ev("=A0&(1/0)") == "#REF!"


def test_unchosen_branch_errors_ignored():
    assert ev("=IF(1,5,A0)") == 5
    assert ev("=IF(0,FOO(),6)") == 6
    assert ev("=IF(1,5,SUM(A1:A10000))") == 5


def test_error_in_comparison_and_functions():
    assert ev("=1/0=1") == "#DIV/0!"
    assert ev("=ABS(A1)", A1="=1/0") == "#DIV/0!"
    assert ev("=ROUND(1,1/0)") == "#DIV/0!"
    assert ev('=UPPER(A1)', A1="=A0") == "#REF!"


# ---------- cycles ----------

def test_deleting_a_member_breaks_the_cycle():
    s = Sheet()
    s.set("A1", "=B1+1"); s.set("B1", "=A1+1")
    assert s.get("A1") == "#CYCLE!"
    s.delete("B1")
    assert s.get("A1") == 1
    assert s.get("B1") == ""


def test_dependent_read_first():
    s = Sheet()
    s.set("A1", "=B1"); s.set("B1", "=A1"); s.set("C1", "=A1*2"); s.set("D1", "=C1+1")
    assert s.get("D1") == "#CYCLE!"
    assert s.get("C1") == "#CYCLE!"
    assert s.get("A1") == "#CYCLE!"


def test_cycle_reached_through_range_and_if():
    s = Sheet()
    s.set("A1", "=B1"); s.set("B1", "=A1")
    s.set("C1", "=SUM(A1:B1)"); s.set("C2", "=IF(1,A1,0)"); s.set("C3", "=COUNT(A1:A1)")
    for c in ["C1", "C2", "C3"]:
        assert s.get(c) == "#CYCLE!"


def test_two_cycles_and_a_bystander():
    s = Sheet()
    s.set("A1", "=A2"); s.set("A2", "=A1")
    s.set("B1", "=B1")
    s.set("C1", "=A1+B1"); s.set("C2", "3")
    assert s.get("C1") == "#CYCLE!"
    assert s.get("B1") == "#CYCLE!"
    assert s.get("C2") == 3


def test_long_cycle():
    s = Sheet()
    s.set("A1", "=A3000+1")
    for i in range(2, 3001):
        s.set(f"A{i}", f"=A{i-1}+1")
    assert s.get("A1500") == "#CYCLE!"
    assert s.get("A3000") == "#CYCLE!"


# ---------- recalculation ----------

def test_recalc_through_range():
    s = Sheet()
    s.set("A1", "1"); s.set("A2", "2"); s.set("B1", "=SUM(A1:A3)")
    assert s.get("B1") == 3
    s.set("A3", "10")
    assert s.get("B1") == 13
    s.set("A2", "x")
    assert s.get("B1") == 11


def test_cell_changes_kind():
    s = Sheet()
    s.set("A1", "=1+1"); s.set("B1", "=A1*2")
    assert s.get("B1") == 4
    s.set("A1", "text")
    assert s.get("B1") == "#VALUE!"
    s.set("A1", "=1/0")
    assert s.get("B1") == "#DIV/0!"
    s.set("A1", "3")
    assert s.get("B1") == 6


def test_break_long_chain_in_the_middle():
    s = Sheet()
    s.set("A1", "1")
    for i in range(2, 5001):
        s.set(f"A{i}", f"=A{i-1}+1")
    assert s.get("A5000") == 5000
    s.delete("A2500")
    assert s.get("A5000") == 2500
    assert s.get("A2499") == 2499


def test_edit_after_from_json():
    s = Sheet(); s.set("A1", "1"); s.set("A2", "=A1+1")
    s2 = Sheet.from_json(s.to_json())
    s2.set("A1", "5")
    assert s2.get("A2") == 6
    assert s.get("A2") == 2


# ---------- robustness ----------

def test_long_formula():
    # The spec sets no limit on formula length: an error value is acceptable, a crash is not.
    got = ev("=" + "+".join(["1"] * 3000))
    assert got == 3000 or (isinstance(got, str) and got.startswith("#")), repr(got)


def test_nested_parentheses():
    assert ev("=" + "(" * 60 + "1" + ")" * 60) == 1


def test_chain_through_ranges():
    s = Sheet()
    s.set("A1", "1")
    for i in range(2, 5001):
        s.set(f"A{i}", f"=SUM(A{i-1}:A{i-1})+1")
    assert s.get("A5000") == 5000


def test_reading_every_cell_of_a_chain():
    s = Sheet()
    s.set("A1", "1")
    for i in range(2, 5001):
        s.set(f"A{i}", f"=A{i-1}+1")
    t = time.perf_counter()
    assert [s.get(f"A{i}") for i in range(1, 5001)] == list(range(1, 5001))
    assert time.perf_counter() - t < 10.0


# ---------- format ----------

@pytest.mark.parametrize("v,want", [
    (2.0, "2"), (1234567.891, "1234567.891"), (0.000123, "0.000123"), (10**15, "1000000000000000"),
    (-2.5, "-2.5"), (2 / 3, "0.6666666667"), ("", ""),
])
def test_format_edges(v, want):
    assert format_value(v) == want


# ---------- json ----------

def test_json_keeps_raw_exactly():
    s = Sheet()
    s.set("A1", " 7 "); s.set("A2", '="q"&"é"'); s.set("A3", "  text "); s.set("A4", "1"); s.delete("A4")
    s2 = Sheet.from_json(s.to_json())
    assert s2.cells() == ["A1", "A2", "A3"]
    assert s2.raw("A1") == " 7 " and s2.raw("A2") == '="q"&"é"' and s2.raw("A3") == "  text "
    assert s2.get("A2") == "qé"
    json.loads(s.to_json())


def test_json_empty_sheet():
    assert Sheet.from_json(Sheet().to_json()).cells() == []


# ---------- CLI ----------

def run_cli(*args, cwd):
    return subprocess.run([sys.executable, "-m", "sheet", *args], cwd=cwd, capture_output=True, text=True,
                          timeout=120, env={**os.environ, "PYTHONPATH": os.getcwd()}, encoding="utf-8")


def test_cli_quoting_and_rows(tmp_path):
    p = tmp_path / "in.csv"
    p.write_text('"a,b",1,x\n2,,\n,=A2*3,=1/0\n', encoding="utf-8")
    r = run_cli("eval", str(p), cwd=tmp_path)
    assert r.returncode == 0, r.stderr
    rows = list(csv.reader(io.StringIO(r.stdout)))
    assert rows == [["a,b", "1", "x"], ["2", "", ""], ["", "6", "#DIV/0!"]]


def test_cli_get_bad_cell_and_missing_args(tmp_path):
    p = tmp_path / "in.csv"
    p.write_text("1\n", encoding="utf-8")
    r = run_cli("get", str(p), "A0", cwd=tmp_path)
    assert r.returncode == 2 and r.stderr.strip()
    r = run_cli("get", str(p), cwd=tmp_path)
    assert r.returncode == 2
    r = run_cli(cwd=tmp_path)
    assert r.returncode == 2


def test_cli_long_chain(tmp_path):
    p = tmp_path / "in.csv"
    p.write_text("1\n" + "".join(f"=A{i-1}+1\n" for i in range(2, 3001)), encoding="utf-8")
    r = run_cli("get", str(p), "A3000", cwd=tmp_path)
    assert r.returncode == 0 and r.stdout.strip() == "3000", r.stderr[-500:]
