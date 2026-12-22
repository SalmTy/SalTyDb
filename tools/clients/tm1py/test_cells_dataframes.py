"""Cells as pandas data frames: every *_dataframe* call of TM1py, reading by
MDX, by view and from a cellset, and writing.

The model and its numbers are described in test_cells_cubes.py. The file is
skipped where pandas is not installed (TM1py works without it; these calls
do not).
"""

import pytest

pd = pytest.importorskip("pandas")

from TM1py.Exceptions import TM1pyRestException  # noqa: E402

from test_cells_cubes import (  # noqa: E402,F401
    COLS,
    CUBE,
    DIMENSIONS,
    GAP_COMPACT_ACCEPT,
    GAP_MEASURES_DIMENSION,
    GAP_PROCESS_RESULT,
    GAP_VIEW_EXTRACT_ZEROS,
    MEASURE_TYPES,
    MEASURES,
    ROWS,
    SEED,
    a_set,
    leaves,
    model,
)
from test_cells_read import GRID, TITLED  # noqa: E402
from test_cells_views import BY_MDX, NATIVE, views  # noqa: E402,F401
from test_cells_write import changed  # noqa: E402

# GRID as rows of a frame: the cells that hold something.
GRID_FRAME = [
    ["Brin A", "Tarv X", "Glem Units", 5.0],
    ["Brin A", "Tarv X", "Glem Rate", 1.5],
    ["Brin B", "Tarv X", "Glem Units", 7.0],
    ["Brin C", "Tarv Y", "Glem Units", 11.0],
    ["Brin Total", "Tarv X", "Glem Units", 12.0],
    ["Brin Total", "Tarv X", "Glem Rate", 1.5],
    ["Brin Total", "Tarv Y", "Glem Units", 11.0],
]
UNITS_AT_X = (
    f"SELECT {a_set(ROWS, 'Brin A', 'Brin B', 'Brin C')} * {a_set(COLS, 'Tarv X')} ON ROWS, "
    f"{a_set(MEASURES, 'Glem Units')} ON COLUMNS FROM [{CUBE}]"
)


def rows(frame):
    """The frame's rows as lists, an empty cell as None."""
    return frame.astype(object).where(frame.notna(), None).values.tolist()


def new_values():
    """A frame in the shape write_dataframe takes: a column for each dimension, then the value."""
    return pd.DataFrame(
        {
            ROWS: ["Brin A", "Brin B", "Brin A"],
            COLS: ["Tarv Y", "Tarv Y", "Tarv Y"],
            MEASURES: ["Glem Units", "Glem Units", "Glem Units"],
            "Value": [1.0, 2.0, 3.0],
        }
    )


# -------------------------------------------------------------------- reading


def test_execute_mdx_dataframe(model):
    frame = model.cells.execute_mdx_dataframe(GRID)
    assert list(frame.columns) == [ROWS, COLS, MEASURES, "Value"]
    assert rows(frame) == GRID_FRAME
    assert str(frame["Value"].dtype) == "float64"
    assert frame["Value"].sum() == 49.0


def test_execute_mdx_dataframe_with_a_title_and_text(model):
    frame = model.cells.execute_mdx_dataframe(TITLED)
    # (The title is not a column; with text among the values TM1py gives them all as text.)
    assert list(frame.columns) == [ROWS, MEASURES, "Value"]
    assert rows(frame) == [["Brin A", "Glem Units", "5"], ["Brin A", "Glem Note", "hello"], ["Brin Total", "Glem Units", "12"]]


def test_execute_mdx_dataframe_with_its_options(model):
    tm1 = model
    with_empty = tm1.cells.execute_mdx_dataframe(GRID, skip_zeros=False)
    assert len(with_empty) == 10
    # (An empty cell comes as "" or as no value, by the version of pandas.)
    assert rows(with_empty)[3][:3] == ["Brin B", "Tarv X", "Glem Rate"] and rows(with_empty)[3][3] in ("", None)
    assert [float(r[3]) for r in rows(with_empty) if r[3] not in ("", None)] == [r[3] for r in GRID_FRAME]
    streamed = tm1.cells.execute_mdx_dataframe(GRID, use_iterative_json=True)
    assert rows(streamed) == GRID_FRAME
    leaves_only = tm1.cells.execute_mdx_dataframe(GRID, skip_consolidated_cells=True)
    assert rows(leaves_only) == GRID_FRAME[:4]
    top = tm1.cells.execute_mdx_dataframe(GRID, top=2)
    assert rows(top) == GRID_FRAME[:2]
    headed = tm1.cells.execute_mdx_dataframe(GRID, mdx_headers=True)
    assert list(headed.columns) == ["[Brindlow].[Brindlow]", "[Tarvesh].[Tarvesh]", "[Glemmick].[Glemmick]", "Value"]
    with_attributes = tm1.cells.execute_mdx_dataframe(UNITS_AT_X, include_attributes=True)
    assert list(with_attributes.columns)[0] == ROWS and list(with_attributes.columns)[-1] == "Value"
    assert list(with_attributes["Value"]) == [5.0, 7.0]


def test_execute_mdx_dataframe_shaped(model):
    tm1 = model
    # A row for each row of the query, a column for each column of it.
    for frame in (tm1.cells.execute_mdx_dataframe_shaped(GRID), tm1.cells.execute_mdx_dataframe(GRID, shaped=True)):
        assert sorted(frame.columns) == sorted([ROWS, COLS, "Glem Units", "Glem Rate"])
        by_row = {(r[ROWS], r[COLS]): (r["Glem Units"], r["Glem Rate"]) for r in frame.to_dict("records")}
        numbers = {k: tuple(None if pd.isna(v) or v == "" else float(v) for v in pair) for k, pair in by_row.items()}
        assert numbers == {
            ("Brin A", "Tarv X"): (5.0, 1.5),
            ("Brin B", "Tarv X"): (7.0, None),
            ("Brin C", "Tarv Y"): (11.0, None),
            ("Brin Total", "Tarv X"): (12.0, 1.5),
            ("Brin Total", "Tarv Y"): (11.0, None),
        }


def test_execute_mdx_dataframe_pivot(model):
    pivot = model.cells.execute_mdx_dataframe_pivot(GRID)
    assert list(pivot.columns) == [("Values", "Glem Rate"), ("Values", "Glem Units")]
    assert pivot.index.names == [ROWS, COLS]
    units, rate = ("Values", "Glem Units"), ("Values", "Glem Rate")
    assert pivot.loc[("Brin A", "Tarv X"), units] == 5 and pivot.loc[("Brin A", "Tarv X"), rate] == 1.5
    assert pivot.loc[("Brin B", "Tarv X"), units] == 7
    assert pivot.loc[("Brin C", "Tarv Y"), units] == 11
    assert pivot.loc[("Brin Total", "Tarv X"), units] == 12 and pivot.loc[("Brin Total", "Tarv X"), rate] == 1.5
    assert pivot.loc[("Brin Total", "Tarv Y"), units] == 11
    # Summed over what the query gave: 5 + 7 + 11 + 12 + 11.
    assert pivot[units].sum() == 46


def test_execute_mdx_dataframe_async(model):
    tm1 = model
    y_only = (
        f"SELECT {a_set(ROWS, 'Brin C', 'Brin Total')} * {a_set(COLS, 'Tarv Y')} ON ROWS, "
        f"{a_set(MEASURES, 'Glem Units')} ON COLUMNS FROM [{CUBE}]"
    )
    # Several queries at once, their rows one after the other in the order given.
    frame = tm1.cells.execute_mdx_dataframe_async([UNITS_AT_X, y_only], max_workers=2)
    assert list(frame.columns) == [ROWS, COLS, MEASURES, "Value"]
    assert rows(frame) == [
        ["Brin A", "Tarv X", "Glem Units", 5.0],
        ["Brin B", "Tarv X", "Glem Units", 7.0],
        ["Brin C", "Tarv Y", "Glem Units", 11.0],
        ["Brin Total", "Tarv Y", "Glem Units", 11.0],
    ]


@pytest.mark.xfail(strict=True, raises=KeyError, reason=GAP_PROCESS_RESULT + "; " + GAP_VIEW_EXTRACT_ZEROS)
def test_execute_mdx_dataframe_through_a_file(model):
    tm1 = model
    # (TM1py makes a view, has a process write it to a file on the server, and reads the file.)
    frame = tm1.cells.execute_mdx_dataframe(UNITS_AT_X, use_blob=True)
    assert list(frame.columns) == [ROWS, COLS, MEASURES, "Value"]
    assert rows(frame) == [["Brin A", "Tarv X", "Glem Units", 5.0], ["Brin B", "Tarv X", "Glem Units", 7.0]]
    assert tm1.views.get_all_names(CUBE) == ([], [])


def test_execute_view_dataframe(views):
    tm1 = views
    native = tm1.cells.execute_view_dataframe(CUBE, NATIVE, private=False)
    assert list(native.columns) == [ROWS, MEASURES, "Value"]
    assert rows(native) == [
        ["Brin A", "Glem Units", 5.0],
        ["Brin A", "Glem Rate", 1.5],
        ["Brin B", "Glem Units", 7.0],
        ["Brin Total", "Glem Units", 12.0],
        ["Brin Total", "Glem Rate", 1.5],
    ]
    by_mdx = tm1.cells.execute_view_dataframe(CUBE, BY_MDX, private=False)
    assert rows(by_mdx) == [["Brin A", "Glem Units", 5.0], ["Brin Total", "Glem Units", 23.0]]


def test_execute_view_dataframe_shaped_and_pivot(views):
    tm1 = views
    shaped = tm1.cells.execute_view_dataframe_shaped(CUBE, NATIVE, private=False)
    assert list(shaped.columns) == [ROWS, "Glem Units", "Glem Rate"]
    assert list(shaped[ROWS]) == ["Brin A", "Brin B", "Brin Total"]
    assert [float(v) for v in shaped["Glem Units"]] == [5.0, 7.0, 12.0]
    assert [None if pd.isna(v) else float(v) for v in shaped["Glem Rate"]] == [1.5, None, 1.5]
    pivot = tm1.cells.execute_view_dataframe_pivot(CUBE, NATIVE, private=False)
    assert list(pivot.index) == ["Brin A", "Brin B", "Brin Total"]
    assert list(pivot[("Values", "Glem Units")]) == [5.0, 7.0, 12.0]
    assert list(pivot[("Values", "Glem Rate")]) == [1.5, 0.0, 1.5]


@pytest.mark.xfail(strict=True, raises=KeyError, reason=GAP_PROCESS_RESULT)
def test_execute_view_dataframe_through_a_file(views):
    frame = views.cells.execute_view_dataframe(CUBE, NATIVE, private=False, use_blob=True)
    assert rows(frame)[0] == ["Brin A", "Glem Units", 5.0]
    assert len(frame) == 5


def test_a_cellset_is_read_as_a_dataframe(model):
    tm1 = model
    frame = tm1.cells.extract_cellset_dataframe(tm1.cells.create_cellset(GRID))
    assert rows(frame) == GRID_FRAME
    shaped = tm1.cells.extract_cellset_dataframe_shaped(tm1.cells.create_cellset(UNITS_AT_X))
    assert list(shaped.columns) == [ROWS, COLS, "Glem Units"]
    assert [float(v) for v in shaped["Glem Units"][:2]] == [5.0, 7.0]
    pivot = tm1.cells.extract_cellset_dataframe_pivot(tm1.cells.create_cellset(UNITS_AT_X))
    assert pivot.loc[("Brin B", "Tarv X"), ("Values", "Glem Units")] == 7


def test_a_dataframe_is_read_in_a_sandbox(model):
    from TM1py import Sandbox

    tm1 = model
    if tm1.sandboxes.exists("Skar Frame Box"):
        tm1.sandboxes.delete("Skar Frame Box")
    tm1.sandboxes.create(Sandbox("Skar Frame Box", False))
    try:
        tm1.cells.write_dataframe(CUBE, new_values(), sandbox_name="Skar Frame Box")
        units_at_y = (
            f"SELECT {a_set(ROWS, 'Brin A', 'Brin B', 'Brin C')} * {a_set(COLS, 'Tarv Y')} ON ROWS, "
            f"{a_set(MEASURES, 'Glem Units')} ON COLUMNS FROM [{CUBE}]"
        )
        inside = tm1.cells.execute_mdx_dataframe(units_at_y, sandbox_name="Skar Frame Box")
        assert rows(inside) == [
            ["Brin A", "Tarv Y", "Glem Units", 4.0],
            ["Brin B", "Tarv Y", "Glem Units", 2.0],
            ["Brin C", "Tarv Y", "Glem Units", 11.0],
        ]
        assert rows(tm1.cells.execute_mdx_dataframe(units_at_y)) == [["Brin C", "Tarv Y", "Glem Units", 11.0]]
        assert leaves(tm1) == SEED
    finally:
        tm1.sandboxes.delete("Skar Frame Box")


# -------------------------------------------------------------------- writing


def test_write_dataframe(model):
    tm1 = model
    # Brin A at Tarv Y is there twice: TM1py adds the two (1 + 3) before it writes.
    assert tm1.cells.write_dataframe(CUBE, new_values()) is None
    assert leaves(tm1) == changed(A_Y_Units=4, B_Y_Units=2)
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv All,Glem Units") == 29


def test_write_dataframe_with_text(model):
    tm1 = model
    frame = pd.DataFrame(
        [["Brin B", "Tarv X", "Glem Note", "noted"], ["Brin B", "Tarv Y", "Glem Note", "again"]],
        columns=[ROWS, COLS, MEASURES, "Value"],
    )
    tm1.cells.write_dataframe(CUBE, frame, dimensions=DIMENSIONS)
    assert leaves(tm1) == changed(B_X_Note="noted", B_Y_Note="again")


def test_write_dataframe_with_columns_in_another_order_and_fixed_elements(model):
    tm1 = model
    frame = pd.DataFrame({"Value": [1.0, 2.0], ROWS: ["Brin A", "Brin B"]})
    tm1.cells.write_dataframe(CUBE, frame, static_dimension_elements={COLS: "Tarv X", MEASURES: "Glem Rate"})
    assert leaves(tm1) == changed(A_X_Rate=1, B_X_Rate=2)
    shuffled = pd.DataFrame({MEASURES: ["Glem Units"], "Value": [6.0], COLS: ["Tarv Y"], ROWS: ["Brin C"]})
    tm1.cells.write_dataframe(CUBE, shuffled, infer_column_order=True)
    assert leaves(tm1) == changed(A_X_Rate=1, B_X_Rate=2, C_Y_Units=6)


def test_what_is_read_as_a_dataframe_is_written_back_elsewhere(model):
    tm1 = model
    frame = tm1.cells.execute_mdx_dataframe(UNITS_AT_X)
    frame[COLS] = "Tarv Y"
    frame["Value"] = frame["Value"] * 10
    tm1.cells.write_dataframe(CUBE, frame)
    # Units of Tarv X times ten, at Tarv Y (Brin C had none at Tarv X and keeps its 11).
    assert leaves(tm1) == changed(A_Y_Units=50, B_Y_Units=70)


def test_write_dataframe_of_the_wrong_shape_is_refused_by_tm1py(model):
    with pytest.raises(ValueError):
        model.cells.write_dataframe(CUBE, new_values()[[ROWS, COLS, "Value"]])
    assert leaves(model) == SEED


@pytest.mark.xfail(strict=True, raises=KeyError, reason=GAP_COMPACT_ACCEPT)
def test_write_dataframe_adding_to_what_is_there(model):
    tm1 = model
    frame = pd.DataFrame([["Brin A", "Tarv X", "Glem Units", 2.0]], columns=[ROWS, COLS, MEASURES, "Value"])
    tm1.cells.write_dataframe(CUBE, frame, increment=True)
    assert leaves(tm1) == changed(A_X_Units=7)


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=GAP_MEASURES_DIMENSION)
def test_write_dataframe_through_a_process(model):
    tm1 = model
    tm1.cells.write_dataframe(CUBE, new_values(), use_ti=True)
    assert leaves(tm1) == changed(A_Y_Units=4, B_Y_Units=2)


@pytest.mark.xfail(strict=True, raises=KeyError, reason=GAP_PROCESS_RESULT)
def test_write_dataframe_through_a_process_told_the_measures(model):
    tm1 = model
    tm1.cells.write_dataframe(CUBE, new_values(), use_ti=True, measure_dimension_elements=MEASURE_TYPES)
    assert leaves(tm1) == changed(A_Y_Units=4, B_Y_Units=2)


@pytest.mark.xfail(strict=True, raises=KeyError, reason=GAP_PROCESS_RESULT)
def test_write_dataframe_through_a_file(model):
    tm1 = model
    tm1.cells.write_dataframe(CUBE, new_values(), use_blob=True)
    assert leaves(tm1) == changed(A_Y_Units=4, B_Y_Units=2)


@pytest.mark.xfail(strict=True, raises=KeyError, reason=GAP_PROCESS_RESULT)
def test_write_dataframe_async(model):
    tm1 = model
    # (A file and a process for each slice of the frame, at the same time; it adds to what is there.)
    frame = pd.DataFrame(
        [["Brin A", "Tarv X", "Glem Units", 2.0], ["Brin B", "Tarv Y", "Glem Units", 4.0], ["Brin C", "Tarv Y", "Glem Units", 1.0]],
        columns=[ROWS, COLS, MEASURES, "Value"],
    )
    tm1.cells.write_dataframe_async(CUBE, frame, slice_size_of_dataframe=1, max_workers=3)
    assert leaves(tm1) == changed(A_X_Units=7, B_Y_Units=4, C_Y_Units=12)


@pytest.mark.xfail(strict=True, raises=KeyError, reason=GAP_PROCESS_RESULT)
def test_clear_with_dataframe(model):
    tm1 = model
    # Every cell of Brin C at Tarv Y, whatever the measure.
    tm1.cells.clear_with_dataframe(CUBE, pd.DataFrame({ROWS: ["Brin C"], COLS: ["Tarv Y"]}))
    assert leaves(tm1) == changed(C_Y_Units=None)
    tm1.cells.clear_with_dataframe(CUBE, pd.DataFrame({ROWS: ["Brin A", "Brin B"], MEASURES: ["Glem Units", "Glem Units"]}))
    assert leaves(tm1) == changed(C_Y_Units=None, A_X_Units=None, B_X_Units=None)
