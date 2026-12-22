"""Rules of a cube: checked, written, read back, seen in the cells, removed.

The model and its numbers are described in test_cells_cubes.py. With the
rule "Rate = Units * 2" at the leaves, Rate is 10 at Brin A, Tarv X (the 1.5
stored there is hidden), 14 at Brin B, Tarv X and 22 at Brin C, Tarv Y.
"""

import pytest
from TM1py import Cube, Rules
from TM1py.Exceptions import TM1pyRestException

from test_cells_cubes import (  # noqa: F401
    COLS,
    CUBE,
    DIMENSIONS,
    GAP_CUBE_CREATE_RULES,
    GAP_CUBE_PATCH,
    GAP_FILTER_REPLACE,
    MEASURES,
    ROWS,
    SEED,
    a_set,
    dimensions,
    leaves,
    member,
    model,
    refused,
)

DOUBLE = "SKIPCHECK;\n['Glem Rate'] = N: ['Glem Units'] * 2;\n"
# The leaves with DOUBLE on: Rate is twice Units wherever Units has a number.
DOUBLED = {
    **SEED,
    ("Brin A", "Tarv X", "Glem Rate"): 10,
    ("Brin B", "Tarv X", "Glem Rate"): 14,
    ("Brin C", "Tarv Y", "Glem Rate"): 22,
}


def test_rules_are_checked_without_being_stored(model):
    tm1 = model
    assert tm1.cubes.check_rules(CUBE) == []
    assert tm1.cubes.check_rules(CUBE, DOUBLE) == []
    assert tm1.cubes.check_rules(CUBE, Rules(DOUBLE)) == []
    errors = tm1.cubes.check_rules(CUBE, "['Glem Rate'] = N: ['Glem Units'] * ;")
    assert len(errors) == 1
    assert errors[0]["LineNumber"] == 1
    assert errors[0]["Message"]
    # Nothing was stored by checking.
    assert not tm1.cubes.get(CUBE).has_rules
    assert leaves(tm1) == SEED


def test_an_error_is_reported_on_its_line(model):
    errors = model.cubes.check_rules(CUBE, "SKIPCHECK;\n\n['Glem Rate'] = N: ['Glem Units'] * 2;\n['Glem Note'] = S: ;\n")
    assert [e["LineNumber"] for e in errors] == [4]


def test_rules_are_written_and_read_back(model):
    tm1 = model
    assert tm1.cubes.update_or_create_rules(CUBE, DOUBLE).ok
    cube = tm1.cubes.get(CUBE)
    assert cube.has_rules
    assert cube.rules.text == DOUBLE
    assert cube.skipcheck is True
    # (TM1py's own reading of the text it got back.)
    assert cube.rules.rule_statements == ["SKIPCHECK", "['GLEM RATE'] = N: ['GLEM UNITS'] * 2"]
    assert cube.rules.feeder_statements == []
    assert tm1.cubes.check_rules(CUBE) == []
    assert tm1.cubes.get_all_names_with_rules(skip_control_cubes=True) == [CUBE]
    assert CUBE not in tm1.cubes.get_all_names_without_rules(skip_control_cubes=True)
    assert CUBE in tm1.cubes.get_all_names_with_rules()


def test_the_cells_follow_the_rules(model):
    tm1 = model
    tm1.cubes.update_or_create_rules(CUBE, Rules(DOUBLE))
    assert leaves(tm1) == DOUBLED
    # Consolidations add what the rule gives: 10 + 14, then + 22.
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv X,Glem Rate") == 24
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv All,Glem Rate") == 46
    # A write to Units is seen in Rate at once.
    tm1.cells.write_value(4, CUBE, ("Brin A", "Tarv Y", "Glem Units"))
    assert tm1.cells.get_value(CUBE, "Brin A,Tarv Y,Glem Rate") == 8
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv All,Glem Rate") == 54


def test_a_calculated_cell_says_so_and_cannot_be_written(model):
    tm1 = model
    tm1.cubes.update_or_create_rules(CUBE, DOUBLE)
    mdx = (
        f"SELECT {a_set(ROWS, 'Brin A', 'Brin Total')} * {a_set(MEASURES, 'Glem Units', 'Glem Rate')} ON 0 "
        f"FROM [{CUBE}] WHERE ({member(COLS, 'Tarv X')})"
    )
    got = tm1.cells.execute_mdx(mdx, cell_properties=["Value", "RuleDerived", "Consolidated", "Updateable"])
    units, rate, total_units, total_rate = got.values()
    assert [c["Value"] for c in got.values()] == [5, 10, 12, 24]
    assert [c["RuleDerived"] for c in got.values()] == [False, True, False, False]
    assert [c["Consolidated"] for c in got.values()] == [False, False, True, True]
    # The bit TM1py reads as "cannot be written" (the 29th) is set on the calculated cell only.
    assert rate["Updateable"] & (1 << 28) != 0
    assert units["Updateable"] & (1 << 28) == 0

    refused(lambda: tm1.cells.write_value(9, CUBE, ("Brin A", "Tarv X", "Glem Rate")), 400)
    refused(lambda: tm1.cells.write(CUBE, {("Brin A", "Tarv X", "Glem Rate"): 9}), 400)
    assert leaves(tm1) == DOUBLED
    # Asked to leave out what cannot be written, TM1py drops the calculated cell and writes the other.
    cells = {("Brin A", "Tarv X", "Glem Rate"): 9, ("Brin A", "Tarv Y", "Glem Units"): 4}
    tm1.cells.write(CUBE, cells, skip_non_updateable=True)
    assert leaves(tm1) == {**DOUBLED, ("Brin A", "Tarv Y", "Glem Units"): 4, ("Brin A", "Tarv Y", "Glem Rate"): 8}
    # And rule-derived cells can be left out of a read.
    stored = tm1.cells.execute_mdx(mdx, skip_rule_derived_cells=True, skip_cell_properties=True, element_unique_names=False)
    assert dict(stored) == {
        ("Brin A", "Tarv X", "Glem Units"): 5,
        ("Brin Total", "Tarv X", "Glem Units"): 12,
        ("Brin Total", "Tarv X", "Glem Rate"): 24,
    }


def test_rules_for_consolidations_and_for_text(model):
    tm1 = model
    rules = (
        "SKIPCHECK;\n"
        "['Glem Rate'] = N: ['Glem Units'] * 2;\n"
        "['Glem Rate'] = C: ['Glem Units'] / 4;\n"
        "['Brin B', 'Glem Note'] = S: 'ruled';\n"
        "FEEDERS;\n"
        "['Glem Units'] => ['Glem Rate'];\n"
    )
    assert tm1.cubes.check_rules(CUBE, rules) == []
    tm1.cubes.update_or_create_rules(CUBE, rules)
    assert tm1.cubes.get(CUBE).rules.text == rules
    assert tm1.cells.get_value(CUBE, "Brin A,Tarv X,Glem Rate") == 10
    # At a consolidation of either dimension the second statement holds: 12 / 4, 5 / 4, 23 / 4.
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv X,Glem Rate") == 3
    assert tm1.cells.get_value(CUBE, "Brin A,Tarv All,Glem Rate") == 1.25
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv All,Glem Rate") == 5.75
    assert tm1.cells.get_value(CUBE, "Brin B,Tarv Y,Glem Note") == "ruled"
    assert tm1.cells.get_value(CUBE, "Brin A,Tarv X,Glem Note") == "hello"


def test_a_calculation_is_traced(model):
    tm1 = model
    tm1.cubes.update_or_create_rules(CUBE, DOUBLE)
    trace = tm1.cells.trace_cell_calculation(CUBE, "Brin A,Tarv X,Glem Rate")
    assert trace["Type"] == "Rule"
    assert trace["Value"] == 10
    assert trace["Statements"] == ["['Glem Rate'] = N: ['Glem Units'] * 2;"]


def test_rules_are_replaced_and_removed(model):
    tm1 = model
    tm1.cubes.update_or_create_rules(CUBE, DOUBLE)
    triple = "['Glem Rate'] = N: ['Glem Units'] * 3;"
    tm1.cubes.update_or_create_rules(CUBE, triple)
    cube = tm1.cubes.get(CUBE)
    assert cube.rules.text == triple and cube.skipcheck is False
    assert tm1.cells.get_value(CUBE, "Brin B,Tarv X,Glem Rate") == 21
    # No rules: the stored number shows again.
    assert tm1.cubes.update_or_create_rules(CUBE, "").ok
    cube = tm1.cubes.get(CUBE)
    assert not cube.has_rules and cube.rules is None
    assert leaves(tm1) == SEED
    assert tm1.cubes.get_all_names_with_rules(skip_control_cubes=True) == []


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=GAP_CUBE_PATCH)
def test_rules_are_written_with_the_cube_object(model):
    # The way TM1py's own examples do it: get the cube, set its rules, update it.
    tm1 = model
    cube = tm1.cubes.get(CUBE)
    cube.rules = Rules(DOUBLE)
    assert tm1.cubes.update(cube).ok
    assert tm1.cubes.get(CUBE).rules.text == DOUBLE
    assert leaves(tm1) == DOUBLED
    cube.rules = None
    assert tm1.cubes.update(cube).ok
    assert leaves(tm1) == DOUBLED  # (a body without "Rules" leaves them as they are)


@pytest.mark.xfail(strict=True, raises=AssertionError, reason=GAP_CUBE_CREATE_RULES)
def test_a_cube_is_created_with_its_rules(dimensions):
    tm1 = dimensions
    assert tm1.cubes.create(Cube(CUBE, DIMENSIONS, DOUBLE)).status_code == 201
    cube = tm1.cubes.get(CUBE)
    assert cube.has_rules, "the cube was made without the rules it was given"
    assert cube.rules.text == DOUBLE
    tm1.cells.write_value(3, CUBE, ("Brin A", "Tarv X", "Glem Units"))
    assert tm1.cells.get_value(CUBE, "Brin A,Tarv X,Glem Rate") == 6


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=GAP_FILTER_REPLACE)
def test_the_cubes_whose_rules_have_a_text_are_found(model):
    tm1 = model
    tm1.cubes.update_or_create_rules(CUBE, DOUBLE)
    assert [cube.name for cube in tm1.cubes.search_for_rule_substring("glem units")] == [CUBE]
    assert tm1.cubes.search_for_rule_substring("Skar Missing") == []
