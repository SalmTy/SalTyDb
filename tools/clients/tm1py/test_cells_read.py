"""Reading cells: one cell, a list of cells, and MDX by every execute_mdx*
call of TM1py that does not give a data frame (those are in
test_cells_dataframes.py), then the cellset calls underneath them.

The model and its numbers are described in test_cells_cubes.py.
"""

import json

import pytest
from mdxpy import MdxBuilder, MdxHierarchySet, Member
from conftest import connect
from test_cells_cubes import (  # noqa: F401
    COLS,
    CUBE,
    MEASURES,
    ROWS,
    a_set,
    cell,
    member,
    model,
    needs_pandas,
    refused,
)

# Rows: the Brindlow elements with each Tarvesh leaf, the empty rows left out;
# columns: the two numeric measures.
GRID = (
    f"SELECT NON EMPTY {a_set(ROWS, 'Brin A', 'Brin B', 'Brin C', 'Brin Total')} * {a_set(COLS, 'Tarv X', 'Tarv Y')} "
    f"ON ROWS, {a_set(MEASURES, 'Glem Units', 'Glem Rate')} ON COLUMNS FROM [{CUBE}]"
)
GRID_ROWS = [("Brin A", "Tarv X"), ("Brin B", "Tarv X"), ("Brin C", "Tarv Y"), ("Brin Total", "Tarv X"), ("Brin Total", "Tarv Y")]
GRID_VALUES = [5, 1.5, 7, None, 11, None, 12, 1.5, 11, None]
# A title, a text measure and a consolidation.
TITLED = (
    f"SELECT {a_set(ROWS, 'Brin A', 'Brin Total')} ON ROWS, {a_set(MEASURES, 'Glem Units', 'Glem Note')} ON COLUMNS "
    f"FROM [{CUBE}] WHERE ({member(COLS, 'Tarv X')})"
)
TITLED_VALUES = [5, "hello", 12, ""]


def grid_cell(row, measure):
    return cell(row[0], row[1], measure)


def test_one_cell_is_read(model):
    tm1 = model
    assert tm1.cells.get_value(CUBE, "Brin A,Tarv X,Glem Units") == 5
    assert tm1.cells.get_value(CUBE, "Brin A,Tarv X,Glem Rate") == 1.5
    assert tm1.cells.get_value(CUBE, "Brin A,Tarv X,Glem Note") == "hello"
    # A cell nothing was put in, and a text cell nothing was put in.
    assert tm1.cells.get_value(CUBE, "Brin B,Tarv Y,Glem Units") is None
    assert tm1.cells.get_value(CUBE, "Brin B,Tarv Y,Glem Note") == ""
    # Consolidations: 5 + 7, then + 11.
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv X,Glem Units") == 12
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv All,Glem Units") == 23
    assert tm1.cells.get_value(CUBE, "Brin C,Tarv All,Glem Units") == 11


def test_one_cell_is_read_by_the_other_ways_of_naming_it(model):
    tm1 = model
    # The hierarchy named, other separators, the dimensions given, members.
    assert tm1.cells.get_value(CUBE, "Brindlow::Brin Total,Tarvesh::Tarv X,Glemmick::Glem Units") == 12
    assert tm1.cells.get_value(CUBE, "Brin B;Tarv X;Glem Units", element_separator=";") == 7
    assert tm1.cells.get_value(CUBE, "Brin C,Tarv Y,Glem Units", dimensions=[ROWS, COLS, MEASURES]) == 11
    members = [Member.of(ROWS, "Brin A"), Member.of(COLS, "Tarv X"), Member.of(MEASURES, "Glem Rate")]
    assert tm1.cells.get_value(CUBE, members) == 1.5
    assert tm1.cells.get_value(CUBE, [(ROWS, "Brin A"), (COLS, "Tarv X"), (MEASURES, "Glem Note")]) == "hello"
    # Names in any case and without their spaces, as TM1 takes them.
    assert tm1.cells.get_value(CUBE, "brintotal,TARV ALL,glem units") == 23


def test_a_cell_of_an_element_that_does_not_exist_is_refused(model):
    said = refused(lambda: model.cells.get_value(CUBE, "Brin Z,Tarv X,Glem Units"), 400)
    assert "does not exist" in said


def test_a_list_of_cells_is_read_in_its_order(model):
    tm1 = model
    cells = ["Brin Total,Tarv All,Glem Units", "Brin A,Tarv X,Glem Note", "Brin B,Tarv Y,Glem Rate", "Brin B,Tarv X,Glem Units"]
    assert tm1.cells.get_values(CUBE, cells) == [23, "hello", None, 7]
    assert tm1.cells.get_values(CUBE, ["Brin C|Tarv Y|Glem Units"], element_separator="|") == [11]


def test_execute_mdx(model):
    got = model.cells.execute_mdx(GRID)
    expected = {}
    values = iter(GRID_VALUES)
    for row in GRID_ROWS:
        for measure in ("Glem Units", "Glem Rate"):
            expected[grid_cell(row, measure)] = {"Value": next(values)}
    assert dict(got) == expected
    # In the order of the cellset: rows first, then columns.
    assert list(got.keys()) == list(expected.keys())
    # (TM1py's dictionary finds a cell whatever the case and spaces of its names.)
    assert got[("[brindlow].[brindlow].[brina]", "[tarvesh].[tarvesh].[tarvx]", "[glemmick].[glemmick].[glemrate]")] == {"Value": 1.5}


def test_execute_mdx_with_a_title_a_text_and_a_consolidation(model):
    got = dict(model.cells.execute_mdx(TITLED))
    assert got == {
        cell("Brin A", "Tarv X", "Glem Units"): {"Value": 5},
        cell("Brin A", "Tarv X", "Glem Note"): {"Value": "hello"},
        cell("Brin Total", "Tarv X", "Glem Units"): {"Value": 12},
        cell("Brin Total", "Tarv X", "Glem Note"): {"Value": ""},
    }


def test_execute_mdx_with_cell_properties(model):
    properties = ["Value", "Ordinal", "RuleDerived", "Consolidated", "Updateable", "FormattedValue"]
    got = dict(model.cells.execute_mdx(TITLED, cell_properties=properties))
    assert list(got.keys()) == [
        cell("Brin A", "Tarv X", "Glem Units"),
        cell("Brin A", "Tarv X", "Glem Note"),
        cell("Brin Total", "Tarv X", "Glem Units"),
        cell("Brin Total", "Tarv X", "Glem Note"),
    ]
    assert [c["Ordinal"] for c in got.values()] == [0, 1, 2, 3]
    assert [c["Value"] for c in got.values()] == TITLED_VALUES
    assert [c["RuleDerived"] for c in got.values()] == [False, False, False, False]
    assert [c["Consolidated"] for c in got.values()] == [False, False, True, False]
    assert all(set(c) == set(properties) for c in got.values())
    # The leaf cells can be written: the bit TM1py tests (the 29th) is not set.
    assert got[cell("Brin A", "Tarv X", "Glem Units")]["Updateable"] & (1 << 28) == 0
    assert got[cell("Brin A", "Tarv X", "Glem Note")]["Updateable"] & (1 << 28) == 0
    assert got[cell("Brin A", "Tarv X", "Glem Note")]["FormattedValue"] == "hello"


def test_execute_mdx_top_and_skip(model):
    tm1 = model
    got = tm1.cells.execute_mdx(GRID, top=2, skip=1)
    assert dict(got) == {
        cell("Brin A", "Tarv X", "Glem Rate"): {"Ordinal": 1, "Value": 1.5},
        cell("Brin B", "Tarv X", "Glem Units"): {"Ordinal": 2, "Value": 7},
    }
    assert [c["Value"] for c in tm1.cells.execute_mdx(GRID, top=3).values()] == [5, 1.5, 7]


def test_execute_mdx_leaving_cells_out(model):
    tm1 = model
    zeros_out = tm1.cells.execute_mdx(TITLED, skip_zeros=True, cell_properties=["Value"])
    assert [c["Value"] for c in zeros_out.values()] == [5, "hello", 12]
    leaves_only = tm1.cells.execute_mdx(TITLED, skip_consolidated_cells=True, cell_properties=["Value"])
    assert list(leaves_only.keys()) == [
        cell("Brin A", "Tarv X", "Glem Units"),
        cell("Brin A", "Tarv X", "Glem Note"),
        cell("Brin Total", "Tarv X", "Glem Note"),
    ]
    both = tm1.cells.execute_mdx(TITLED, skip_zeros=True, skip_consolidated_cells=True, skip_rule_derived_cells=True)
    assert [c["Value"] for c in both.values()] == [5, "hello"]


def test_execute_mdx_by_element_names(model):
    got = model.cells.execute_mdx(TITLED, element_unique_names=False, skip_cell_properties=True)
    assert dict(got) == {
        ("Brin A", "Tarv X", "Glem Units"): 5,
        ("Brin A", "Tarv X", "Glem Note"): "hello",
        ("Brin Total", "Tarv X", "Glem Units"): 12,
        ("Brin Total", "Tarv X", "Glem Note"): "",
    }


def test_execute_mdx_read_in_parts_by_several_workers(model):
    # (TM1py reads the axes and the cells apart, and the cells in partitions.)
    got = model.cells.execute_mdx(GRID, max_workers=2, async_axis=1)
    assert [c["Value"] for c in got.values()] == GRID_VALUES
    assert list(got.keys())[4] == cell("Brin C", "Tarv Y", "Glem Units")


def test_execute_mdx_async(model):
    got = model.cells.execute_mdx_async(GRID, max_workers=3)
    assert [c["Value"] for c in got.values()] == GRID_VALUES
    assert list(got.keys())[0] == cell("Brin A", "Tarv X", "Glem Units")
    assert list(got.keys())[-1] == cell("Brin Total", "Tarv Y", "Glem Rate")


def test_execute_mdx_built_with_mdxpy(model):
    query = (
        MdxBuilder.from_cube(CUBE)
        .rows_non_empty()
        .add_hierarchy_set_to_row_axis(MdxHierarchySet.all_leaves(ROWS))
        .add_hierarchy_set_to_column_axis(MdxHierarchySet.members([Member.of(MEASURES, "Glem Units")]))
        .add_member_to_where(Member.of(COLS, "Tarv All"))
    )
    got = model.cells.execute_mdx(query.to_mdx(), element_unique_names=False, skip_cell_properties=True)
    assert dict(got) == {
        ("Brin A", "Tarv All", "Glem Units"): 5,
        ("Brin B", "Tarv All", "Glem Units"): 7,
        ("Brin C", "Tarv All", "Glem Units"): 11,
    }


def test_execute_mdx_raw(model):
    raw = model.cells.execute_mdx_raw(GRID)
    assert raw["Cube"] == {"Name": CUBE, "Dimensions": [{"Name": ROWS}, {"Name": COLS}, {"Name": MEASURES}]}
    assert [axis["Ordinal"] for axis in raw["Axes"]] == [0, 1]
    assert [axis["Cardinality"] for axis in raw["Axes"]] == [2, 5]
    columns, rows = raw["Axes"]
    assert [[m["Name"] for m in t["Members"]] for t in columns["Tuples"]] == [["Glem Units"], ["Glem Rate"]]
    assert [tuple(m["Name"] for m in t["Members"]) for t in rows["Tuples"]] == GRID_ROWS
    assert [t["Ordinal"] for t in rows["Tuples"]] == [0, 1, 2, 3, 4]
    assert raw["Cells"] == [{"Value": v} for v in GRID_VALUES]


def test_execute_mdx_raw_with_properties_of_members_and_elements(model):
    raw = model.cells.execute_mdx_raw(
        TITLED,
        cell_properties=["Value", "Ordinal"],
        elem_properties=["Name", "Type"],
        member_properties=["Name", "UniqueName"],
        include_hierarchies=True,
    )
    assert [axis["Cardinality"] for axis in raw["Axes"]] == [2, 2, 1]
    columns, rows, titles = raw["Axes"]
    assert columns["Hierarchies"] == [{"Name": MEASURES, "Dimension": {"Name": MEASURES}}]
    assert [t["Members"] for t in rows["Tuples"]] == [
        [{"Name": "Brin A", "UniqueName": member(ROWS, "Brin A"), "Element": {"Name": "Brin A", "Type": "Numeric"}}],
        [{"Name": "Brin Total", "UniqueName": member(ROWS, "Brin Total"), "Element": {"Name": "Brin Total", "Type": "Consolidated"}}],
    ]
    assert [t["Members"][0]["Element"] for t in columns["Tuples"]] == [
        {"Name": "Glem Units", "Type": "Numeric"},
        {"Name": "Glem Note", "Type": "String"},
    ]
    assert titles["Tuples"][0]["Members"][0]["UniqueName"] == member(COLS, "Tarv X")
    assert raw["Cells"] == [{"Ordinal": i, "Value": v} for i, v in enumerate(TITLED_VALUES)]


def test_execute_mdx_values(model):
    tm1 = model
    assert list(tm1.cells.execute_mdx_values(GRID)) == GRID_VALUES
    assert list(tm1.cells.execute_mdx_values(TITLED)) == TITLED_VALUES
    assert list(tm1.cells.execute_mdx_values(GRID, skip_zeros=True)) == [5, 1.5, 7, 11, 12, 1.5, 11]


def test_execute_mdx_values_in_the_compact_form(model):
    assert list(model.cells.execute_mdx_values(GRID, use_compact_json=True)) == GRID_VALUES


def test_execute_mdx_rows_and_values(model):
    got = model.cells.execute_mdx_rows_and_values(GRID)
    values = [[5, 1.5], [7, None], [11, None], [12, 1.5], [11, None]]
    assert dict(got) == {(member(ROWS, r), member(COLS, c)): v for (r, c), v in zip(GRID_ROWS, values)}
    by_name = model.cells.execute_mdx_rows_and_values(TITLED, element_unique_names=False)
    assert dict(by_name) == {("Brin A",): [5, "hello"], ("Brin Total",): [12, ""]}


def test_execute_mdx_rows_and_values_string_set(model):
    tm1 = model
    # Every text of the row headers and the text cells, once.
    assert set(tm1.cells.execute_mdx_rows_and_values_string_set(TITLED)) == {"Brin A", "Brin Total", "hello"}
    assert set(tm1.cells.execute_mdx_rows_and_values_string_set(GRID)) == {
        "Brin A", "Brin B", "Brin C", "Brin Total", "Tarv X", "Tarv Y",
    }
    assert "HELLO" in tm1.cells.execute_mdx_rows_and_values_string_set(TITLED)


def test_execute_mdx_csv(model):
    tm1 = model
    # (Empty cells are left out unless asked for.)
    assert tm1.cells.execute_mdx_csv(GRID).split("\r\n") == [
        "Brindlow,Tarvesh,Glemmick,Value",
        "Brin A,Tarv X,Glem Units,5",
        "Brin A,Tarv X,Glem Rate,1.5",
        "Brin B,Tarv X,Glem Units,7",
        "Brin C,Tarv Y,Glem Units,11",
        "Brin Total,Tarv X,Glem Units,12",
        "Brin Total,Tarv X,Glem Rate,1.5",
        "Brin Total,Tarv Y,Glem Units,11",
    ]
    assert tm1.cells.execute_mdx_csv(TITLED).split("\r\n") == [
        "Brindlow,Glemmick,Value",
        "Brin A,Glem Units,5",
        "Brin A,Glem Note,hello",
        "Brin Total,Glem Units,12",
    ]


def test_execute_mdx_csv_with_its_options(model):
    tm1 = model
    with_empty = tm1.cells.execute_mdx_csv(TITLED, skip_zeros=False, line_separator="|", value_separator=";")
    # (TM1py leaves its own line separator after the last line.)
    assert with_empty.rstrip("|").split("|") == [
        "Brindlow;Glemmick;Value",
        "Brin A;Glem Units;5",
        "Brin A;Glem Note;hello",
        "Brin Total;Glem Units;12",
        "Brin Total;Glem Note;",
    ]
    leaves_only = tm1.cells.execute_mdx_csv(TITLED, skip_consolidated_cells=True)
    assert leaves_only.split("\r\n") == ["Brindlow,Glemmick,Value", "Brin A,Glem Units,5", "Brin A,Glem Note,hello"]
    headed = tm1.cells.execute_mdx_csv(TITLED, mdx_headers=True)
    assert headed.split("\r\n")[0] == "[Brindlow].[Brindlow],[Glemmick].[Glemmick],Value"
    top = tm1.cells.execute_mdx_csv(GRID, top=2)
    assert top.split("\r\n") == ["Brindlow,Tarvesh,Glemmick,Value", "Brin A,Tarv X,Glem Units,5", "Brin A,Tarv X,Glem Rate,1.5"]


def test_execute_mdx_csv_read_as_a_stream(model):
    # (TM1py parses the answer piece by piece with ijson.)
    got = model.cells.execute_mdx_csv(TITLED, use_iterative_json=True)
    assert got.split("\r\n") == ["Brindlow,Glemmick,Value", "Brin A,Glem Units,5", "Brin A,Glem Note,hello", "Brin Total,Glem Units,12"]


GAP_VIEW_EXTRACT_ZEROS = (
    "a difference from what TM1py asks for: with use_blob=True TM1py leaves zeros out by default "
    "(skip_zeros=True) and has its process set ViewExtractSkipZeroesSet on the view it makes of the MDX; "
    "SalTyDB feeds a process whose source is an MDX view every cell of its cellset (docs/processes.md: the "
    "ViewExtract settings apply to native views), so the empty cell comes back as a row with 0. "
    "NOT ESTABLISHED what TM1 does here: it was not checked against a TM1 server"
)


@needs_pandas
@pytest.mark.xfail(strict=True, raises=AssertionError, reason=GAP_VIEW_EXTRACT_ZEROS)
def test_execute_mdx_csv_through_a_file(model):
    tm1 = model
    # (TM1py makes a view, has a process write it to a file on the server, and reads the file.)
    mdx = (
        f"SELECT {a_set(ROWS, 'Brin A', 'Brin B', 'Brin C')} * {a_set(COLS, 'Tarv X')} ON ROWS, "
        f"{a_set(MEASURES, 'Glem Units')} ON COLUMNS FROM [{CUBE}]"
    )
    got = tm1.cells.execute_mdx_csv(mdx, use_blob=True)
    # What the caller asked for: the cells that hold something (skip_zeros is on by default). The
    # empty cell of Brin C comes back too, as a row with 0.
    assert got.split("\r\n")[:3] == [
        '"Brindlow","Tarvesh","Glemmick","Value"',
        '"Brin A","Tarv X","Glem Units","5"',
        '"Brin B","Tarv X","Glem Units","7"',
    ]
    assert got.count("\r\n") == 3
    assert tm1.views.get_all_names(CUBE) == ([], [])


def test_execute_mdx_elements_value_dict(model):
    tm1 = model
    assert tm1.cells.execute_mdx_elements_value_dict(TITLED) == {
        "Brin A|Glem Units": "5",
        "Brin A|Glem Note": "hello",
        "Brin Total|Glem Units": "12",
    }
    assert tm1.cells.execute_mdx_elements_value_dict(GRID, element_separator="/")["Brin Total/Tarv X/Glem Rate"] == "1.5"


def test_execute_mdx_cellcount(model):
    tm1 = model
    assert tm1.cells.execute_mdx_cellcount(GRID) == 10
    assert tm1.cells.execute_mdx_cellcount(TITLED) == 4
    with pytest.warns(PendingDeprecationWarning):
        assert tm1.cells.get_cellset_cells_count(TITLED) == 4


def test_execute_mdx_ui_array_and_dygraph(model):
    tm1 = model
    array = tm1.cells.execute_mdx_ui_array(GRID)
    assert array["titles"] == []
    assert array["cells"] == {
        "Page": {
            "Brin A / Tarv X": [5.0, 1.5],
            "Brin B / Tarv X": [7.0, 0.0],
            "Brin C / Tarv Y": [11.0, 0.0],
            "Brin Total / Tarv X": [12.0, 1.5],
            "Brin Total / Tarv Y": [11.0, 0.0],
        }
    }
    assert [h["name"] for h in array["headers"][0]] == ["Glem Units", "Glem Rate"]
    dygraph = tm1.cells.execute_mdx_ui_dygraph(GRID)
    assert dygraph["cells"] == {"Page": [["Glem Units", 5.0, 7.0, 11.0, 12.0, 11.0], ["Glem Rate", 1.5, 0.0, 0.0, 1.5, 0.0]]}
    assert [h["name"] for h in dygraph["headers"][1]] == [f"{r} / {c}" for r, c in GRID_ROWS]


def test_a_cellset_is_made_read_piece_by_piece_and_deleted(model):
    tm1 = model
    cellset = tm1.cells.create_cellset(TITLED)
    keep = {"delete_cellset": False}
    assert tm1.cells.extract_cellset_cellcount(cellset, **keep) == 4
    assert [axis["Cardinality"] for axis in tm1.cells.extract_cellset_axes_cardinality(cellset)["Axes"]] == [2, 2, 1]
    assert tm1.cells.extract_cellset_composition(cellset, **keep) == (CUBE, [member(COLS, "")[:-3]], [member(ROWS, "")[:-3]], [member(MEASURES, "")[:-3]])
    assert tm1.cells.extract_cellset_cube_with_dimensions(cellset, **keep)["Cube"]["Dimensions"] == [{"Name": ROWS}, {"Name": COLS}, {"Name": MEASURES}]
    assert list(tm1.cells.extract_cellset_values(cellset, **keep)) == TITLED_VALUES
    assert tm1.cells.extract_cellset_cells_raw(cellset, **keep)["Cells"] == [{"Value": v} for v in TITLED_VALUES]
    assert "Cells" not in tm1.cells.extract_cellset_metadata_raw(cellset, **keep)
    # A partition is the box between two cells, its corners: from cell 1 (first row, second
    # column) to cell 3 (second row, second column) it is the second column.
    assert tm1.cells.extract_cellset_partition(cellset, partition_start_ordinal=1, partition_end_ordinal=3) == [
        {"Ordinal": 1, "Value": "hello"},
        {"Ordinal": 3, "Value": ""},
    ]
    assert tm1.cells.extract_cellset_partition(cellset, 0, 3, cell_properties=["Value"]) == [{"Value": v} for v in TITLED_VALUES]
    assert dict(tm1.cells.extract_cellset_rows_and_values(cellset, **keep)) == {
        (member(ROWS, "Brin A"),): [5, "hello"],
        (member(ROWS, "Brin Total"),): [12, ""],
    }
    assert tm1.cells.extract_cellset_csv(cellset, **keep).split("\r\n")[1:] == ["Brin A,Glem Units,5", "Brin A,Glem Note,hello", "Brin Total,Glem Units,12"]
    assert tm1.cells.extract_cellset_raw(cellset, **keep)["Cells"] == [{"Value": v} for v in TITLED_VALUES]
    assert tm1.cells.extract_cellset_raw_response(cellset, **keep).status_code == 200
    assert [c["Value"] for c in tm1.cells.extract_cellset_async(cellset, **keep).values()] == TITLED_VALUES
    # The last reading deletes it (TM1py's default), and then it is gone.
    assert [c["Value"] for c in tm1.cells.extract_cellset(cellset).values()] == TITLED_VALUES
    refused(lambda: tm1.cells.extract_cellset_cellcount(cellset, **keep), 404)
    refused(lambda: tm1.cells.delete_cellset(cellset), 404)


def test_a_cellset_is_deleted_by_hand(model):
    tm1 = model
    cellset = tm1.cells.create_cellset(GRID)
    assert tm1.cells.delete_cellset(cellset).status_code == 204
    refused(lambda: tm1.cells.extract_cellset_values(cellset, delete_cellset=False), 404)


def test_mdx_that_is_wrong_is_refused(model):
    tm1 = model
    refused(lambda: tm1.cells.execute_mdx("SELECT FROM"), 400)
    refused(lambda: tm1.cells.execute_mdx(f"SELECT {a_set(ROWS, 'Brin A')} ON 0 FROM [Skarrow Missing]"), 400)
    said = refused(lambda: tm1.cells.execute_mdx(f"SELECT {a_set(ROWS, 'Brin Z')} ON 0 FROM [{CUBE}]"), 400)
    assert "Brin Z" in said


def test_a_member_named_without_its_hierarchy_is_refused(model):
    """By design, not a gap: the server's `Engine.MdxStrictNames` is on by
    default, and then a member must be named [Dimension].[Hierarchy].[Member].
    TM1 takes [Dimension].[Member] too; MDX written by hand that way needs
    `"MdxStrictNames": false` (docs/configuration.md). What TM1py and mdxpy
    build themselves names the hierarchy, so their own calls are not touched.
    """
    short = f"SELECT {{[{ROWS}].[Brin A]}} ON 0 FROM [{CUBE}] WHERE ([{COLS}].[Tarv X],[{MEASURES}].[Glem Units])"
    said = refused(lambda: model.cells.execute_mdx_values(short), 400)
    assert "must be fully qualified" in said
    full = f"SELECT {a_set(ROWS, 'Brin A')} ON 0 FROM [{CUBE}] WHERE ({member(COLS, 'Tarv X')},{member(MEASURES, 'Glem Units')})"
    assert list(model.cells.execute_mdx_values(full)) == [5]


def test_the_requests_a_read_sends(model, server):
    """The same read by plain requests in the shapes TM1py sends them (seen
    by recording it): ExecuteMDX gives an ID, the cellset is read with one
    $expand, then deleted."""
    tm1 = model
    answer = tm1.connection.POST("/ExecuteMDX", data=json.dumps({"MDX": TITLED}))
    assert answer.status_code == 201
    cellset = answer.json()["ID"]
    read = tm1.connection.GET(
        f"/Cellsets('{cellset}')?$expand=Cube($select=Name;$expand=Dimensions($select=Name)),"
        "Axes($expand=Tuples($expand=Members($select=Name))),Cells($select=Value)"
    ).json()
    assert read["ID"] == cellset
    assert read["Cells"] == [{"Value": v} for v in TITLED_VALUES]
    assert tm1.connection.GET(f"/Cellsets('{cellset}')/Cells/$count").text == "4"
    assert tm1.connection.DELETE(f"/Cellsets('{cellset}')").status_code == 204


def test_a_read_in_async_requests_mode(model, server):
    # (The timeout is there so that the scenario ends: TM1py has none of its own.)
    tm1 = connect(server, async_requests_mode=True, timeout=3)
    try:
        assert list(tm1.cells.execute_mdx_values(TITLED)) == TITLED_VALUES
        assert tm1.cells.get_value(CUBE, "Brin Total,Tarv All,Glem Units") == 23
    finally:
        tm1.logout()
