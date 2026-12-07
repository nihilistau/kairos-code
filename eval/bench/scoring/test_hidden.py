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


# ---------- raw input ----------

def test_numbers_and_text():
    s = Sheet()
    s.set("A1", "42"); s.set("A2", "-3.5"); s.set("A3", "1e3"); s.set("A4", " 7 "); s.set("A5", "hello")
    assert s.get("A1") == 42 and isinstance(s.get("A1"), int)
    assert s.get("A2") == -3.5
    assert s.get("A3") == 1000 and isinstance(s.get("A3"), int)
    assert s.get("A4") == 7
    assert s.get("A5") == "hello"
    assert s.get("B1") == ""


def test_raw_and_cells_and_case():
    s = Sheet()
    s.set("b2", "=1+1"); s.set("A1", "x")
    assert s.raw("B2") == "=1+1"
    assert s.get("b2") == 2
    assert s.cells() == ["A1", "B2"]
    s.delete("a1")
    assert s.cells() == ["B2"]
    assert s.raw("A1") == ""


@pytest.mark.parametrize("bad", ["1A", "A", "", "ABC1", "A0", "A10000", "A-1", "A1.5"])
def test_invalid_names(bad):
    s = Sheet()
    with pytest.raises(ValueError):
        s.set(bad, "1")
    with pytest.raises(ValueError):
        s.get(bad)


# ---------- arithmetic ----------

@pytest.mark.parametrize("f,want", [
    ("=1+2*3", 7), ("=(1+2)*3", 9), ("=10/4", 2.5), ("=1/2*4", 2), ("=2^3^2", 512),
    ("=-2^2", 4), ("=2^-1", 0.5), ("= 1 +  2 ", 3), ("=--3", 3), ("=7-2-1", 4), ("=2*3/4", 1.5),
    ("=+5", 5), ("=1e2+1", 101),
])
def test_arithmetic(f, want):
    got = ev(f)
    assert got == pytest.approx(want)
    if isinstance(want, int):
        assert isinstance(got, int), f"{f} -> {got!r} should be int"


def test_float_type():
    assert isinstance(ev("=10/4"), float)


def test_refs_and_empty():
    assert ev("=A1*2+1", A1="10") == 21
    assert ev("=A1+1") == 1
    assert ev("=a1+B1", A1="2", B1="3") == 5


def test_text_in_arithmetic():
    assert ev("=A1+1", A1="abc") == "#VALUE!"
    assert ev('="a"*2') == "#VALUE!"


# ---------- comparison and concat ----------

@pytest.mark.parametrize("f,want", [
    ("=1<2", 1), ("=2<1", 0), ("=1=1", 1), ("=1<>1", 0), ("=2>=2", 1), ("=3<=2", 0),
    ('="a"<"b"', 1), ('="a"="a"', 1), ('=1="1"', 0), ("=1+1=2", 1), ("=1<2+3", 1),
])
def test_comparison(f, want):
    assert ev(f) == want


def test_compare_number_text_order_is_error():
    assert ev('=1<"a"') == "#VALUE!"


def test_concat():
    assert ev('="a"&"b"') == "ab"
    assert ev('="x"&1+2') == "x3"
    assert ev('=A1&"!"', A1="hi") == "hi!"
    assert ev('=B1&"!"') == "!"
    assert ev('=0.1+0.2&""') == "0.3"
    assert ev('=1/4&"%"') == "0.25%"


# ---------- functions ----------

def test_sum_avg_min_max_count():
    cells = dict(A1="1", A2="2", A3="x", A4="", B1="4", B2="=A1+A2")
    assert ev("=SUM(A1:B4)", **cells) == 10
    assert ev("=sum(B4:A1)", **cells) == 10
    assert ev("=COUNT(A1:B4)", **cells) == 4
    assert ev("=AVG(A1:A4)", **cells) == pytest.approx(1.5)
    assert ev("=MIN(A1:B2)", **cells) == 1
    assert ev("=MAX(A1:B2,10)", **cells) == 10
    assert ev("=SUM(A1,A2,3)", **cells) == 6
    assert ev("=SUM(1+1,A1:A2)", **cells) == 5


def test_empty_aggregates():
    assert ev("=AVG(C1:C3)") == "#DIV/0!"
    assert ev("=MIN(C1:C3)") == 0
    assert ev("=MAX(C1:C3)") == 0
    assert ev("=COUNT(C1:C3)") == 0
    assert ev("=SUM(C1:C3)") == 0


def test_if_lazy():
    assert ev("=IF(1,2,3)") == 2
    assert ev("=IF(0,2,3)") == 3
    assert ev("=IF(A1>5,\"big\",\"small\")", A1="9") == "big"
    assert ev("=IF(1,5,1/0)") == 5
    assert ev("=IF(0,1/0,6)") == 6
    assert ev("=IF(1/0,1,2)") == "#DIV/0!"


def test_text_functions():
    assert ev('=LEN("hello")') == 5
    assert ev('=UPPER("abC")') == "ABC"
    assert ev('=lower(A1)', A1="XyZ") == "xyz"
    assert ev("=ROUND(2.5,0)") == 3
    assert ev("=ROUND(-2.5,0)") == -3
    assert ev("=ROUND(1.2345,2)") == pytest.approx(1.23)
    assert ev("=ROUND(0.125,2)") == pytest.approx(0.13)
    assert ev("=ABS(-4)") == 4


def test_name_errors():
    assert ev("=FOO(1)") == "#NAME?"
    assert ev("=IF(1,2)") == "#NAME?"
    assert ev("=ABS(1,2)") == "#NAME?"


def test_range_outside_function():
    assert ev("=A1:A2") == "#VALUE!"
    assert ev("=A1:A2+1") == "#VALUE!"


# ---------- errors ----------

@pytest.mark.parametrize("f,want", [
    ("=1/0", "#DIV/0!"), ("=1+", "#PARSE!"), ("=(1", "#PARSE!"), ("=1)", "#PARSE!"), ("=", "#PARSE!"),
    ('="abc', "#PARSE!"), ("=1 2", "#PARSE!"), ("=A0+1", "#REF!"), ("=A10000", "#REF!"), ("=AAA1", "#REF!"),
])
def test_errors(f, want):
    assert ev(f) == want


def test_error_propagation():
    s = Sheet()
    s.set("A1", "=1/0"); s.set("A2", "=A1+1"); s.set("A3", "=SUM(A1:A2)"); s.set("A4", '=A2&"x"')
    s.set("A5", "=LEN(A1)")
    for c in ["A1", "A2", "A3", "A4", "A5"]:
        assert s.get(c) == "#DIV/0!"


def test_first_error_wins():
    assert ev("=(1/0)+A1", A1="x") == "#DIV/0!"


# ---------- cycles ----------

def test_self_cycle():
    s = Sheet(); s.set("A1", "=A1+1")
    assert s.get("A1") == "#CYCLE!"


def test_cycle_and_dependents():
    s = Sheet()
    s.set("A1", "=B1"); s.set("B1", "=C1"); s.set("C1", "=A1"); s.set("D1", "=A1+1"); s.set("E1", "5")
    for c in ["A1", "B1", "C1", "D1"]:
        assert s.get(c) == "#CYCLE!"
    assert s.get("E1") == 5
    s.set("C1", "7")
    assert s.get("A1") == 7 and s.get("B1") == 7 and s.get("D1") == 8


def test_cycle_through_range():
    s = Sheet(); s.set("A1", "=SUM(A1:A3)"); s.set("A2", "1")
    assert s.get("A1") == "#CYCLE!"


# ---------- recalculation ----------

def test_recalc_on_change():
    s = Sheet()
    s.set("A1", "1"); s.set("A2", "=A1*10"); s.set("A3", "=A2+A1")
    assert s.get("A3") == 11
    s.set("A1", "2")
    assert s.get("A3") == 22
    s.set("A2", "100")
    assert s.get("A3") == 102
    s.delete("A1")
    assert s.get("A3") == 100


# ---------- format ----------

@pytest.mark.parametrize("v,want", [
    (3, "3"), (2.5, "2.5"), (0.1 + 0.2, "0.3"), (1 / 3, "0.3333333333"), (-0.5, "-0.5"), ("x", "x"),
    ("#DIV/0!", "#DIV/0!"), (1e20, "1e+20"),
])
def test_format(v, want):
    assert format_value(v) == want


# ---------- json ----------

def test_json_roundtrip():
    s = Sheet(); s.set("A1", "1"); s.set("B2", "=A1+1"); s.set("C3", "hi")
    t = s.to_json()
    json.loads(t)
    s2 = Sheet.from_json(t)
    assert s2.cells() == ["A1", "B2", "C3"]
    assert s2.get("B2") == 2 and s2.raw("B2") == "=A1+1"


# ---------- CLI ----------

def run_cli(*args, cwd):
    return subprocess.run([sys.executable, "-m", "sheet", *args], cwd=cwd, capture_output=True, text=True,
                          timeout=60, env={**os.environ, "PYTHONPATH": os.getcwd()})


def test_cli_eval(tmp_path):
    p = tmp_path / "in.csv"
    p.write_text('1,2,=A1+B1\n"=SUM(A1:C1)",x,=1/3\n', encoding="utf-8")
    r = run_cli("eval", str(p), cwd=tmp_path)
    assert r.returncode == 0, r.stderr
    rows = [l for l in r.stdout.strip().splitlines()]
    assert rows[0] == "1,2,3"
    assert rows[1] == "6,x,0.3333333333"


def test_cli_get(tmp_path):
    p = tmp_path / "in.csv"
    p.write_text("5,=A1*2\n", encoding="utf-8")
    r = run_cli("get", str(p), "B1", cwd=tmp_path)
    assert r.returncode == 0 and r.stdout.strip() == "10"


def test_cli_errors(tmp_path):
    r = run_cli("eval", str(tmp_path / "missing.csv"), cwd=tmp_path)
    assert r.returncode == 2 and r.stderr.strip()
    r = run_cli("frobnicate", cwd=tmp_path)
    assert r.returncode == 2


# ---------- performance ----------

def test_long_chain():
    s = Sheet()
    s.set("A1", "1")
    for i in range(2, 5001):
        s.set(f"A{i}", f"=A{i-1}+1")
    assert s.get("A5000") == 5000
    t = time.perf_counter()
    s.set("A1", "10")
    assert s.get("A5000") == 5009
    assert time.perf_counter() - t < 1.0


def test_big_sum():
    t = time.perf_counter()
    s = Sheet()
    for i in range(1, 10000):
        s.set(f"A{i}", str(i)); s.set(f"B{i}", "1")
    s.set("C1", "=SUM(A1:B9999)")
    assert s.get("C1") == 49995000 + 9999
    assert time.perf_counter() - t < 2.0
