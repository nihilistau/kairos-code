import datetime
import os
import subprocess
import sys
import time
from decimal import Decimal

import pytest

from ledger import Journal, LedgerError, format_amount

BASIC = """; household
2024-01-05 Grocery store
    Expenses:Food      42.50
    Assets:Bank

2024-01-06 Salary
    Assets:Bank      2000
    Income:Job      -2000
"""


def err(text):
    with pytest.raises(LedgerError) as e:
        Journal.parse(text)
    return e.value


# ---------- parsing ----------

def test_parse_basic():
    j = Journal.parse(BASIC)
    assert len(j.transactions) == 2
    t = j.transactions[0]
    assert t.date == datetime.date(2024, 1, 5)
    assert t.payee == "Grocery store"
    assert t.postings == [("Expenses:Food", Decimal("42.50")), ("Assets:Bank", Decimal("-42.50"))]


def test_amounts_are_decimal():
    j = Journal.parse(BASIC)
    for t in j.transactions:
        for _, amount in t.postings:
            assert isinstance(amount, Decimal)


def test_empty_text():
    assert Journal.parse("").transactions == []
    assert Journal.parse("\n\n; only a comment\n").transactions == []
    assert Journal().transactions == []


def test_comments_and_blank_lines_inside_a_transaction():
    j = Journal.parse(
        "2024-01-05 Shop\n"
        "    Expenses:Food  5\n"
        "\n"
        "    ; indented comment\n"
        "# hash comment\n"
        "    Assets:Cash\n"
    )
    assert j.transactions[0].postings == [("Expenses:Food", Decimal("5")), ("Assets:Cash", Decimal("-5"))]


def test_crlf_and_tabs():
    j = Journal.parse("2024-01-05 Shop\r\n\tExpenses:Food\t5\r\n\tAssets:Cash\r\n")
    assert j.transactions[0].payee == "Shop"
    assert j.balance("Assets") == Decimal("-5")


def test_payee_is_trimmed_and_keeps_inner_spaces():
    j = Journal.parse("2024-01-05    The  Corner Shop  \n Expenses:Food 5\n Assets:Cash -5\n")
    assert j.transactions[0].payee == "The  Corner Shop"


def test_no_final_newline():
    j = Journal.parse("2024-01-05 Shop\n Expenses:Food 5\n Assets:Cash")
    assert j.balance("Assets:Cash") == Decimal("-5")


def test_three_postings_one_missing():
    j = Journal.parse(
        "2024-02-01 Split\n Expenses:Food 10.10\n Expenses:Fuel 20.20\n Liabilities:Card\n"
    )
    assert j.balance("Liabilities:Card") == Decimal("-30.30")


def test_exact_decimal_sum():
    lines = ["2024-03-01 Dimes"] + [" Expenses:Misc 0.10"] * 3 + [" Assets:Cash -0.30"]
    j = Journal.parse("\n".join(lines))
    assert j.balance("Expenses") == Decimal("0.30")


def test_sorted_by_date_and_stable():
    j = Journal.parse(
        "2024-02-01 B\n Assets:A 1\n Equity:E -1\n"
        "2024-01-01 A\n Assets:A 1\n Equity:E -1\n"
        "2024-02-01 C\n Assets:A 1\n Equity:E -1\n"
    )
    assert [t.payee for t in j.transactions] == ["A", "B", "C"]


@pytest.mark.parametrize("amount", ["5", "-5.5", "0.05", "007", "12.30"])
def test_valid_amounts(amount):
    j = Journal.parse(f"2024-01-01 X\n Assets:A {amount}\n Equity:E\n")
    assert j.balance("Assets:A") == Decimal(amount)


# ---------- errors ----------

@pytest.mark.parametrize("amount", ["+5", "1,000", "5.", ".5", "1.234", "1e3", "abc", "--1", "$5"])
def test_invalid_amounts(amount):
    e = err(f"2024-01-01 X\n Assets:A {amount}\n Equity:E\n")
    assert (e.line, e.message) == (2, "invalid amount")


def test_too_many_fields_is_invalid_amount():
    e = err("2024-01-01 X\n Assets:A 5 USD\n Equity:E\n")
    assert (e.line, e.message) == (2, "invalid amount")


@pytest.mark.parametrize("date", ["2024-02-30", "2024-13-01", "2024-1-5", "24-01-05", "2023-02-29", "2024/01/05"])
def test_invalid_dates(date):
    e = err(f"; c\n{date} X\n Assets:A 5\n Equity:E\n")
    assert (e.line, e.message) == (2, "invalid date")


def test_leap_day_is_valid():
    assert Journal.parse("2024-02-29 X\n Assets:A 5\n Equity:E\n").transactions[0].date.day == 29


def test_non_header_text_is_invalid_date():
    e = err("hello world\n")
    assert (e.line, e.message) == (1, "invalid date")


def test_missing_payee():
    e = err("2024-01-01\n Assets:A 5\n Equity:E\n")
    assert (e.line, e.message) == (1, "missing payee")
    e = err("2024-01-01   \n Assets:A 5\n Equity:E\n")
    assert e.message == "missing payee"


def test_posting_outside_transaction():
    e = err("; start\n  Assets:A 5\n")
    assert (e.line, e.message) == (2, "posting outside transaction")


@pytest.mark.parametrize(
    "account",
    ["Cash", "assets:Bank", "Assets:", "Assets::Bank", ":Assets", "Assets:Ba.nk", "AssetsX:Bank", "Assets:Bank:"],
)
def test_invalid_accounts(account):
    e = err(f"2024-01-01 X\n Equity:E 5\n {account} -5\n")
    assert (e.line, e.message) == (3, "invalid account")


def test_valid_account_characters():
    j = Journal.parse("2024-01-01 X\n Assets:Bank_2:a-b:9 5\n Equity:E\n")
    assert j.accounts() == ["Assets:Bank_2:a-b:9", "Equity:E"]


def test_more_than_one_missing_amount():
    e = err("2024-01-01 X\n Assets:A\n Expenses:F 5\n Equity:E\n")
    assert (e.line, e.message) == (4, "more than one missing amount")


def test_too_few_postings():
    e = err("2024-01-01 X\n Assets:A 0\n\n2024-01-02 Y\n Assets:A 1\n Equity:E -1\n")
    assert (e.line, e.message) == (1, "too few postings")
    e = err("2024-01-01 X\n")
    assert (e.line, e.message) == (1, "too few postings")


def test_unbalanced():
    e = err("\n\n2024-01-01 X\n Assets:A 5\n Equity:E -4.99\n")
    assert (e.line, e.message) == (3, "unbalanced transaction")


def test_first_error_wins():
    e = err("2024-01-01 X\n Assets:A 5\n Equity:E -4\n2024-99-99 Y\n")
    assert (e.line, e.message) == (1, "unbalanced transaction")
    e = err("2024-01-01 X\n Assets:A 5\n Bogus:E -5\n2024-99-99 Y\n")
    assert (e.line, e.message) == (3, "invalid account")


def test_error_str_and_type():
    e = err("2024-01-01\n")
    assert str(e) == "line 1: missing payee"
    assert isinstance(e, Exception)


# ---------- add ----------

def test_add_and_types():
    j = Journal()
    j.add("2024-01-05", "Grocer", [("Expenses:Food", "42.50"), ("Assets:Bank", None)])
    j.add(datetime.date(2024, 1, 1), " Opening ", [("Assets:Bank", 100), ("Equity:Open", Decimal("-100"))])
    assert [t.payee for t in j.transactions] == ["Opening", "Grocer"]
    assert j.balance("Assets:Bank") == Decimal("57.50")


@pytest.mark.parametrize(
    "args, message",
    [
        (("2024-02-30", "X", [("Assets:A", "1"), ("Equity:E", None)]), "invalid date"),
        (("2024-01-01", "  ", [("Assets:A", "1"), ("Equity:E", None)]), "missing payee"),
        (("2024-01-01", "X", [("Nope:A", "1"), ("Equity:E", None)]), "invalid account"),
        (("2024-01-01", "X", [("Assets:A", "1.234"), ("Equity:E", None)]), "invalid amount"),
        (("2024-01-01", "X", [("Assets:A", None), ("Equity:E", None)]), "more than one missing amount"),
        (("2024-01-01", "X", [("Assets:A", "1")]), "too few postings"),
        (("2024-01-01", "X", [("Assets:A", "1"), ("Equity:E", "1")]), "unbalanced transaction"),
    ],
)
def test_add_errors_change_nothing(args, message):
    j = Journal.parse(BASIC)
    before = j.to_text()
    with pytest.raises(LedgerError) as e:
        j.add(*args)
    assert (e.value.line, e.value.message) == (0, message)
    assert j.to_text() == before


# ---------- queries ----------

def test_accounts_sorted():
    assert Journal.parse(BASIC).accounts() == ["Assets:Bank", "Expenses:Food", "Income:Job"]


def test_balance_covers_children_on_segment_boundary():
    j = Journal.parse(
        "2024-01-01 X\n Assets:Bank 10\n Assets:Bank:Savings 5\n Assets:Bankrupt 1\n Equity:E\n"
    )
    assert j.balance("Assets:Bank") == Decimal("15")
    assert j.balance("Assets") == Decimal("16")
    assert j.balance("Assets:Bank:Savings") == Decimal("5")
    assert j.balance("Assets:Ban") == Decimal("0")


def test_balance_unknown_is_zero_decimal():
    b = Journal.parse(BASIC).balance("Liabilities")
    assert b == 0 and isinstance(b, Decimal)


def test_balance_until_is_inclusive():
    j = Journal.parse(BASIC)
    assert j.balance("Assets", until="2024-01-04") == 0
    assert j.balance("Assets", until="2024-01-05") == Decimal("-42.50")
    assert j.balance("Assets", until=datetime.date(2024, 1, 6)) == Decimal("1957.50")


def test_register():
    j = Journal.parse(BASIC)
    assert j.register("Assets") == [
        (datetime.date(2024, 1, 5), "Grocery store", Decimal("-42.50"), Decimal("-42.50")),
        (datetime.date(2024, 1, 6), "Salary", Decimal("2000"), Decimal("1957.50")),
    ]
    assert j.register("Equity") == []


def test_register_two_postings_in_one_transaction():
    j = Journal.parse("2024-01-01 X\n Assets:A 1\n Assets:B 2\n Equity:E\n")
    assert [(r[2], r[3]) for r in j.register("Assets")] == [(Decimal(1), Decimal(1)), (Decimal(2), Decimal(3))]


def test_monthly():
    j = Journal.parse(
        "2024-03-10 C\n Expenses:Food 3\n Assets:A\n"
        "2024-01-10 A\n Expenses:Food 1\n Assets:A\n"
        "2024-01-20 B\n Expenses:Fuel 2\n Assets:A\n"
        "2023-12-31 Z\n Expenses:Food 9\n Assets:A\n"
    )
    m = j.monthly("Expenses")
    assert m == {"2023-12": Decimal(9), "2024-01": Decimal(3), "2024-03": Decimal(3)}
    assert list(m) == ["2023-12", "2024-01", "2024-03"]
    assert j.monthly("Income") == {}


@pytest.mark.parametrize(
    "value, text",
    [
        ("1234.5", "1,234.50"),
        ("-0.05", "-0.05"),
        ("0", "0.00"),
        ("-0.00", "0.00"),
        ("1000000", "1,000,000.00"),
        ("-1234567.89", "-1,234,567.89"),
        ("999.99", "999.99"),
    ],
)
def test_format_amount(value, text):
    assert format_amount(Decimal(value)) == text


def test_report():
    assert Journal.parse(BASIC).report() == (
        "    1,957.50  Assets\n"
        "    1,957.50    Bank\n"
        "       42.50  Expenses\n"
        "       42.50    Food\n"
        "   -2,000.00  Income\n"
        "   -2,000.00    Job\n"
        "------------\n"
        "        0.00"
    )


def test_report_skips_zero_lines_and_adds_ancestors():
    j = Journal.parse(
        "2024-01-01 In\n Assets:Bank:Savings 5\n Equity:E\n"
        "2024-01-02 Move\n Assets:Cash 7\n Assets:Cash -7\n"
    )
    assert j.report() == (
        "        5.00  Assets\n"
        "        5.00    Bank\n"
        "        5.00      Savings\n"
        "       -5.00  Equity\n"
        "       -5.00    E\n"
        "------------\n"
        "        0.00"
    )


def test_report_empty():
    assert Journal().report() == "------------\n        0.00"


# ---------- to_text ----------

def test_to_text_is_canonical():
    assert Journal.parse(BASIC).to_text() == (
        "2024-01-05 Grocery store\n"
        "    Expenses:Food  42.50\n"
        "    Assets:Bank  -42.50\n"
        "\n"
        "2024-01-06 Salary\n"
        "    Assets:Bank  2000.00\n"
        "    Income:Job  -2000.00\n"
    )
    assert Journal().to_text() == ""


def test_round_trip():
    j = Journal.parse(BASIC)
    j.add("2023-12-31", "Opening", [("Assets:Bank", "1234567.8"), ("Equity:Open", None)])
    again = Journal.parse(j.to_text())
    assert again == j
    assert again.to_text() == j.to_text()
    assert again.transactions[0].payee == "Opening"


# ---------- CLI ----------

def cli(tmp_path, text, *args):
    p = tmp_path / "j.txt"
    p.write_text(text, encoding="utf-8")
    full = [a if a != "FILE" else str(p) for a in args]
    return subprocess.run(
        [sys.executable, "-m", "ledger", *full], capture_output=True, text=True, timeout=30, cwd=os.getcwd()
    )


def test_cli_check_ok(tmp_path):
    r = cli(tmp_path, BASIC, "check", "FILE")
    assert r.returncode == 0 and r.stdout.strip() == "ok"


def test_cli_check_error(tmp_path):
    r = cli(tmp_path, "2024-01-01 X\n Assets:A 5\n Equity:E -4\n", "check", "FILE")
    assert r.returncode == 1
    assert r.stderr.strip() == "line 1: unbalanced transaction"
    assert r.stdout.strip() == ""


def test_cli_balance_report(tmp_path):
    r = cli(tmp_path, BASIC, "balance", "FILE")
    assert r.returncode == 0
    assert r.stdout.rstrip("\n").splitlines() == Journal.parse(BASIC).report().splitlines()


def test_cli_balance_account(tmp_path):
    r = cli(tmp_path, BASIC, "balance", "FILE", "Assets")
    assert r.returncode == 0 and r.stdout.strip() == "1,957.50"


def test_cli_register(tmp_path):
    r = cli(tmp_path, BASIC, "register", "FILE", "Assets:Bank")
    assert r.returncode == 0
    assert r.stdout.rstrip("\n").split("\n") == [
        "2024-01-05\tGrocery store\t-42.50\t-42.50",
        "2024-01-06\tSalary\t2,000.00\t1,957.50",
    ]


def test_cli_error_in_other_commands(tmp_path):
    r = cli(tmp_path, "nonsense\n", "balance", "FILE")
    assert r.returncode == 1 and r.stderr.strip() == "line 1: invalid date"


def test_cli_missing_file(tmp_path):
    r = subprocess.run(
        [sys.executable, "-m", "ledger", "check", str(tmp_path / "nope.txt")],
        capture_output=True, text=True, timeout=30,
    )
    assert r.returncode == 2 and r.stderr.strip() != ""


# ---------- speed ----------

def test_speed():
    parts = []
    for i in range(20000):
        d = datetime.date(2020, 1, 1) + datetime.timedelta(days=i % 1500)
        parts.append(f"{d.isoformat()} Shop {i}\n    Expenses:Food:Item{i % 50}  {i % 97}.25\n    Assets:Bank:Acct{i % 7}\n")
    text = "\n".join(parts)
    t0 = time.time()
    j = Journal.parse(text)
    b = j.balance("Assets")
    took = time.time() - t0
    assert b == -sum(Decimal(i % 97) + Decimal("0.25") for i in range(20000))
    assert len(j.transactions) == 20000
    assert took < 3.0, took
