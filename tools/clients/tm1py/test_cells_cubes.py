"""Cubes: create, describe, delete. Also what the other test_cells_* files
share: a small model of invented names that each scenario builds for itself
and removes again.

The model (every number below is put in by hand, and every expected value in
these files is worked out by hand from them):

    Brindlow   Brin A, Brin B, Brin C; Brin Total = A + B + C
    Tarvesh    Tarv X, Tarv Y; Tarv All = X + Y
    Glemmick   Glem Units, Glem Rate (numbers), Glem Note (text)
    Skarrow    the cube over the three

    Units   Brin A, Tarv X = 5     Brin B, Tarv X = 7     Brin C, Tarv Y = 11
    Rate    Brin A, Tarv X = 1.5
    Note    Brin A, Tarv X = "hello"

so Units of Brin Total is 12 at Tarv X, 11 at Tarv Y and 23 at Tarv All.

A scenario marked xfail(strict) is a gap of the server: the reason says what
TM1py sends, what the server answers and what TM1py expects. Strict, so the
mark must be taken away when the gap is closed.
"""

import importlib.util

import pytest
from TM1py import Cube, Dimension, Hierarchy
from TM1py.Exceptions import TM1pyRestException

ROWS, COLS, MEASURES, CUBE = "Brindlow", "Tarvesh", "Glemmick", "Skarrow"
DIMENSIONS = [ROWS, COLS, MEASURES]
SEED = {
    ("Brin A", "Tarv X", "Glem Units"): 5,
    ("Brin B", "Tarv X", "Glem Units"): 7,
    ("Brin C", "Tarv Y", "Glem Units"): 11,
    ("Brin A", "Tarv X", "Glem Rate"): 1.5,
    ("Brin A", "Tarv X", "Glem Note"): "hello",
}
# What TM1py is told of the measures when it must not ask the server.
MEASURE_TYPES = {"Glem Units": "Numeric", "Glem Rate": "Numeric", "Glem Note": "String"}

GAP_MEASURES_DIMENSION = (
    "server gap: GET Cubes('Skarrow')/MeasuresDimension?$select=Name is answered 404 "
    "\"'MeasuresDimension' is not a property or action of Cube.\"; TM1py asks it from version 11.8.018 on "
    "(CubeService.get_measure_dimension, and through CellService.get_elements_from_all_measure_hierarchies "
    "every write by a process or a file that is not told the measures' types)"
)
GAP_FILTER_REPLACE = (
    "server gap: $filter with replace() is answered 400 \"Function replace unknown or currently not "
    "supported!\"; TM1py compares names without their spaces that way (CubeService.search_for_dimension, "
    "search_for_dimension_substring, search_for_rule_substring)"
)
GAP_CUBE_PATCH = (
    "server gap: PATCH Cubes('Skarrow') with the body TM1py's Cube object makes "
    "({\"Name\", \"Dimensions@odata.bind\", \"Rules\"}) is answered 400 \"Cube PATCH does not support "
    "'Dimensions@odata.bind'.\"; CubeService.update sends cube.body whole, with the cube's own dimensions"
)
GAP_CUBE_CREATE_RULES = (
    "server gap: POST Cubes with \"Rules\" in the body is answered 201 and the rules are dropped "
    "(\"Rules\":null in the answer); TM1py's Cube(name, dimensions, rules) creates a cube with its rules "
    "in one request (CubeService.create sends cube.body)"
)


GAP_BARE_COUNT = (
    "server gap: GET ModelCubes()?$select=Name&$top=0&$count (a $count with no value) is answered 400 "
    "\"$count must be true or false.\"; TM1py counts the cubes that are not control cubes that way and reads "
    "\"@odata.count\" (CubeService.get_number_of_cubes with skip_control_cubes)"
)

GAP_COMPACT_ACCEPT = (
    "server gap: \"tm1.compact=v0\" in the Accept header is not acted on (the server gives the compact form "
    "only for $format): GET Cellsets('id')?$expand=Cells($select=Value) with Accept "
    "\"application/json;tm1.compact=v0;odata.metadata=none,text/plain\" is answered 200 with the usual "
    "{\"Cells\":[{\"Value\":5},...]}; TM1py asks that way (RestService.add_compact_json_header) and reads "
    "response[\"value\"][1] (Utils.extract_compact_json_cellset): KeyError 'value'"
)
GAP_ASYNC_NO_CONTENT = (
    "server gap: in TM1py's async_requests_mode, after DELETE Cellsets('id') with \"Prefer: respond-async,"
    "wait=55\" is answered 202, GET _async('id') with TM1py's Accept (\"application/json;odata.metadata=none,"
    "text/plain\") is answered 204 with nothing once the request is done; TM1py polls until it sees 200 or "
    "201 (RestService._poll_async_response), so it never ends (here: until the timeout the scenario sets). "
    "Every request whose own answer is 204 does this: deleting a cellset after any read, every write"
)
GAP_PROCESS_RESULT = (
    "server gap: POST ExecuteProcessWithReturn?$expand=* is answered 201 "
    "{\"ProcessExecuteStatusCode\":\"CompletedSuccessfully\"} with no \"ErrorLogFile\"; TM1py reads "
    "execution_summary[\"ErrorLogFile\"] whatever the status (ProcessService._execute_with_return_parse_response, "
    "written for an answer that has \"ErrorLogFile\": null when there is none): KeyError 'ErrorLogFile'. The process has run and "
    "the cells are written, but every TM1py call that runs a process of its own fails after it: writes with "
    "use_ti or use_blob, write_async, clear, the reads with use_blob"
)
GAP_VIEW_EXTRACT_ZEROS = (
    "and behind that gap a second one, seen only with TM1py's reading of the process result patched in a "
    "scratch copy: a process whose data source is an MDX view feeds its Data procedure the empty cells too, "
    "although its Prolog says ViewExtractSkipZeroesSet(cube, view, 1) (TM1py: CellService.export_to_blob), so "
    "the file has a line \"Brin C\",\"Tarv X\",\"Glem Units\",\"0\" that TM1 leaves out"
)
# The calls of TM1py that go through a file on the server need pandas inside TM1py.
needs_pandas = pytest.mark.skipif(importlib.util.find_spec("pandas") is None, reason="pandas is not installed")


def member(dimension, element):
    """An element's unique name, as the server gives it."""
    return f"[{dimension}].[{dimension}].[{element}]"


def cell(row, col, measure):
    """A cell of Skarrow as TM1py names it in its answers."""
    return (member(ROWS, row), member(COLS, col), member(MEASURES, measure))


def a_set(dimension, *elements):
    return "{" + ",".join(member(dimension, e) for e in elements) + "}"


def _dimension(name, numbers, total=None, texts=()):
    hierarchy = Hierarchy(name, name)
    for element in numbers:
        hierarchy.add_element(element, "Numeric")
    for element in texts:
        hierarchy.add_element(element, "String")
    if total:
        hierarchy.add_element(total, "Consolidated")
        for element in numbers:
            hierarchy.add_edge(total, element, 1)
    return Dimension(name, [hierarchy])


def remove_model(tm1, cubes=(CUBE,)):
    for cube in cubes:
        if tm1.cubes.exists(cube):
            tm1.cubes.delete(cube)
    for dimension in DIMENSIONS:
        if tm1.dimensions.exists(dimension):
            tm1.dimensions.delete(dimension)


def make_dimensions(tm1):
    tm1.dimensions.create(_dimension(ROWS, ["Brin A", "Brin B", "Brin C"], total="Brin Total"))
    tm1.dimensions.create(_dimension(COLS, ["Tarv X", "Tarv Y"], total="Tarv All"))
    tm1.dimensions.create(_dimension(MEASURES, ["Glem Units", "Glem Rate"], texts=["Glem Note"]))


@pytest.fixture
def dimensions(tm1):
    """The three dimensions and no cube; removed afterwards, with the cubes named Skarrow*."""
    extra = ("Skarrow", "Skarrow Two")
    remove_model(tm1, extra)
    make_dimensions(tm1)
    yield tm1
    remove_model(tm1, extra)


@pytest.fixture
def model(tm1):
    """The model with its numbers in; removed afterwards."""
    remove_model(tm1)
    make_dimensions(tm1)
    tm1.cubes.create(Cube(CUBE, DIMENSIONS))
    tm1.cells.write_values(CUBE, SEED)
    yield tm1
    remove_model(tm1)


def leaves(tm1, **more):
    """Every leaf cell of Skarrow that holds something, by element names."""
    mdx = (
        f"SELECT {a_set(ROWS, 'Brin A', 'Brin B', 'Brin C')} * {a_set(COLS, 'Tarv X', 'Tarv Y')} ON ROWS, "
        f"{a_set(MEASURES, 'Glem Units', 'Glem Rate', 'Glem Note')} ON COLUMNS FROM [{CUBE}]"
    )
    found = tm1.cells.execute_mdx(
        mdx, element_unique_names=False, skip_cell_properties=True, skip_zeros=True, **more
    )
    return {tuple(names): value for names, value in found.items()}


def refused(call, status):
    """The call is refused with this status; gives the server's message."""
    with pytest.raises(TM1pyRestException) as failure:
        call()
    assert failure.value.status_code == status, failure.value
    return str(failure.value)


# ---------------------------------------------------------------- scenarios


def test_a_cube_is_created_described_and_deleted(dimensions):
    tm1 = dimensions
    assert not tm1.cubes.exists(CUBE)
    before = tm1.cubes.get_number_of_cubes()

    assert tm1.cubes.create(Cube(CUBE, DIMENSIONS)).status_code == 201

    assert tm1.cubes.exists(CUBE)
    assert tm1.cubes.get_number_of_cubes() == before + 1
    assert CUBE in tm1.cubes.get_all_names()
    assert CUBE in tm1.cubes.get_all_names(skip_control_cubes=True)
    assert CUBE in [cube.name for cube in tm1.cubes.get_all()]
    assert CUBE in [cube.name for cube in tm1.cubes.get_model_cubes()]
    assert CUBE not in [cube.name for cube in tm1.cubes.get_control_cubes()]
    assert tm1.cubes.get_dimension_names(CUBE) == DIMENSIONS
    assert tm1.cells.get_dimension_names_for_writing(CUBE) == DIMENSIONS

    cube = tm1.cubes.get(CUBE)
    assert cube.name == CUBE
    assert cube.dimensions == DIMENSIONS
    assert not cube.has_rules
    assert cube.rules is None
    assert CUBE in tm1.cubes.get_all_names_without_rules(skip_control_cubes=True)
    assert CUBE not in tm1.cubes.get_all_names_with_rules(skip_control_cubes=True)

    assert tm1.cubes.delete(CUBE).status_code == 204
    assert not tm1.cubes.exists(CUBE)
    assert CUBE not in tm1.cubes.get_all_names()
    assert tm1.cubes.get_number_of_cubes() == before


def test_a_new_cube_is_empty_and_takes_a_value(dimensions):
    tm1 = dimensions
    tm1.cubes.create(Cube(CUBE, DIMENSIONS))
    assert leaves(tm1) == {}
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv All,Glem Units") is None
    tm1.cells.write_value(4, CUBE, ("Brin B", "Tarv Y", "Glem Units"))
    assert leaves(tm1) == {("Brin B", "Tarv Y", "Glem Units"): 4}
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv All,Glem Units") == 4


def test_the_last_data_update_of_a_cube_moves_with_a_write(model):
    tm1 = model
    first = tm1.cubes.get_last_data_update(CUBE)
    # (The form TM1 gives: 2026-12-22T08:30:04.364Z.)
    assert len(first) == 24 and first[10] == "T" and first.endswith("Z"), first
    tm1.cells.write_value(6, CUBE, ("Brin A", "Tarv X", "Glem Units"))
    assert tm1.cubes.get_last_data_update(CUBE) >= first


def test_a_cube_of_the_same_name_is_refused(dimensions):
    tm1 = dimensions
    tm1.cubes.create(Cube(CUBE, DIMENSIONS))
    assert "already exists" in refused(lambda: tm1.cubes.create(Cube(CUBE, [ROWS, COLS])), 400)
    # (The first cube is as it was.)
    assert tm1.cubes.get_dimension_names(CUBE) == DIMENSIONS


def test_a_cube_over_a_dimension_that_does_not_exist_is_refused(dimensions):
    tm1 = dimensions
    refused(lambda: tm1.cubes.create(Cube(CUBE, [ROWS, "Brindlow Missing"])), 404)
    assert not tm1.cubes.exists(CUBE)


def test_a_cube_that_does_not_exist_is_not_found(dimensions):
    tm1 = dimensions
    assert not tm1.cubes.exists(CUBE)
    refused(lambda: tm1.cubes.get(CUBE), 404)
    refused(lambda: tm1.cubes.delete(CUBE), 404)
    refused(lambda: tm1.cells.get_value(CUBE, "Brin A,Tarv X,Glem Units", dimensions=DIMENSIONS), 400)


def test_a_dimension_a_cube_uses_cannot_be_deleted(model):
    tm1 = model
    refused(lambda: tm1.dimensions.delete(MEASURES), 400)
    assert tm1.dimensions.exists(MEASURES)
    assert tm1.cells.get_value(CUBE, "Brin A,Tarv X,Glem Units") == 5
    # Once the cube is gone the dimension goes.
    tm1.cubes.delete(CUBE)
    assert tm1.dimensions.delete(MEASURES).status_code == 204


def test_deleting_a_cube_takes_its_cells_with_it(model):
    tm1 = model
    assert leaves(tm1) == SEED
    tm1.cubes.delete(CUBE)
    # The same name again: a new, empty cube.
    tm1.cubes.create(Cube(CUBE, DIMENSIONS))
    assert leaves(tm1) == {}


def test_update_or_create_makes_the_cube_when_it_is_not_there(dimensions):
    tm1 = dimensions
    assert tm1.cubes.update_or_create(Cube(CUBE, DIMENSIONS)).status_code == 201
    assert tm1.cubes.get_dimension_names(CUBE) == DIMENSIONS


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=GAP_CUBE_PATCH)
def test_update_or_create_updates_the_cube_when_it_is_there(model):
    tm1 = model
    assert tm1.cubes.update_or_create(Cube(CUBE, DIMENSIONS)).ok
    assert leaves(tm1) == SEED


def test_a_cube_is_locked_and_unlocked(model):
    tm1 = model
    assert tm1.cubes.lock(CUBE).status_code == 204
    assert tm1.cubes.unlock(CUBE).status_code == 204
    tm1.cells.write_value(6, CUBE, ("Brin A", "Tarv X", "Glem Units"))
    assert tm1.cells.get_value(CUBE, "Brin A,Tarv X,Glem Units") == 6


def test_a_random_intersection_is_a_cell_of_the_cube(model):
    tm1 = model
    row, col, measure = tm1.cubes.get_random_intersection(CUBE)
    assert row in ("Brin A", "Brin B", "Brin C", "Brin Total")
    assert col in ("Tarv X", "Tarv Y", "Tarv All")
    assert measure in ("Glem Units", "Glem Rate", "Glem Note")


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=GAP_BARE_COUNT)
def test_the_cubes_that_are_not_control_cubes_are_counted(model):
    tm1 = model
    counted = tm1.cubes.get_number_of_cubes(skip_control_cubes=True)
    assert counted == len(tm1.cubes.get_all_names(skip_control_cubes=True))
    tm1.cubes.delete(CUBE)
    assert tm1.cubes.get_number_of_cubes(skip_control_cubes=True) == counted - 1


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=GAP_MEASURES_DIMENSION)
def test_the_measure_dimension_is_the_last_one(model):
    assert model.cubes.get_measure_dimension(CUBE) == MEASURES


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=GAP_FILTER_REPLACE)
def test_the_cubes_that_use_a_dimension_are_found(model):
    tm1 = model
    assert tm1.cubes.search_for_dimension(ROWS, skip_control_cubes=True) == [CUBE]
    assert tm1.cubes.search_for_dimension("brind low", skip_control_cubes=True) == [CUBE]
    assert tm1.cubes.search_for_dimension("Brindlow Missing") == []


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=GAP_FILTER_REPLACE)
def test_the_cubes_that_use_a_dimension_are_found_by_a_part_of_its_name(model):
    found = model.cubes.search_for_dimension_substring("rindl", skip_control_cubes=True)
    assert found == {CUBE: [ROWS]}
