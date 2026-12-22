"""Views, native and MDX, public and private: made, read back, executed by
every execute_view* call of TM1py that does not give a data frame (those are
in test_cells_dataframes.py), changed and deleted.

The model and its numbers are described in test_cells_cubes.py.
"""

import pytest
from TM1py import AnonymousSubset, MDXView, NativeView
from TM1py.Exceptions import TM1pyRestException

from test_cells_cubes import (  # noqa: F401
    COLS,
    CUBE,
    GAP_PROCESS_RESULT,
    MEASURES,
    ROWS,
    a_set,
    cell,
    member,
    model,
    needs_pandas,
    refused,
)

NATIVE, BY_MDX, MINE = "Skar Native", "Skar Mdx", "Skar Mine"
# The MDX view: two rows, Units, at the total of Tarvesh.
VIEW_MDX = (
    f"SELECT {a_set(ROWS, 'Brin A', 'Brin Total')} ON ROWS, {a_set(MEASURES, 'Glem Units')} ON COLUMNS "
    f"FROM [{CUBE}] WHERE ({member(COLS, 'Tarv All')})"
)
# What the native view shows (rows Brin A, Brin B, Brin Total; columns Units,
# Rate; title Tarv X), and the MDX view.
NATIVE_VALUES = [5, 1.5, 7, None, 12, 1.5]
MDX_VALUES = [5, 23]

GAP_FILTER_ISOF = (
    "server gap: $filter with isof() is answered 400 \"Function isof unknown or currently not supported!\"; "
    "TM1py looks for the native views that use a subset with "
    "Cubes?$expand=PrivateViews($filter=isof(tm1.NativeView) and ...),Views(...) "
    "(ViewService.search_subset_in_native_views)"
)


def native_view(name=NATIVE):
    view = NativeView(CUBE, name, suppress_empty_columns=False, suppress_empty_rows=False)
    view.add_row(ROWS, subset=AnonymousSubset(ROWS, ROWS, elements=["Brin A", "Brin B", "Brin Total"]))
    view.add_column(MEASURES, subset=AnonymousSubset(MEASURES, MEASURES, elements=["Glem Units", "Glem Rate"]))
    view.add_title(COLS, selection="Tarv X", subset=AnonymousSubset(COLS, COLS, elements=["Tarv X", "Tarv Y"]))
    return view


@pytest.fixture
def views(model):
    """The model with a native and an MDX view (public). They go with the cube."""
    tm1 = model
    assert tm1.views.create(native_view(), private=False).status_code == 201
    assert tm1.views.create(MDXView(CUBE, BY_MDX, VIEW_MDX), private=False).status_code == 201
    return tm1


def test_views_are_made_and_listed(views):
    tm1 = views
    # (private, public) for a name; a flag for the one asked.
    assert tm1.views.exists(CUBE, NATIVE) == (False, True)
    assert tm1.views.exists(CUBE, BY_MDX, private=False) is True
    assert tm1.views.exists(CUBE, BY_MDX, private=True) is False
    assert tm1.views.exists(CUBE, "Skar Missing") == (False, False)
    assert tm1.views.get_all_names(CUBE) == ([], [NATIVE, BY_MDX])
    private, public = tm1.views.get_all(CUBE)
    assert private == []
    assert [(type(v).__name__, v.name) for v in public] == [("NativeView", NATIVE), ("MDXView", BY_MDX)]
    assert tm1.views.is_native_view(CUBE, NATIVE) and not tm1.views.is_mdx_view(CUBE, NATIVE)
    assert tm1.views.is_mdx_view(CUBE, BY_MDX) and not tm1.views.is_native_view(CUBE, BY_MDX)


def test_a_native_view_is_read_back_as_it_was_made(views):
    tm1 = views
    view = tm1.views.get_native_view(CUBE, NATIVE)
    assert view.name == NATIVE and view.cube == CUBE
    assert view.suppress_empty_rows is False and view.suppress_empty_columns is False
    assert [(axis.dimension_name, axis.subset.elements) for axis in view.rows] == [(ROWS, ["Brin A", "Brin B", "Brin Total"])]
    assert [(axis.dimension_name, axis.subset.elements) for axis in view.columns] == [(MEASURES, ["Glem Units", "Glem Rate"])]
    assert [(axis.dimension_name, axis.subset.elements, axis.selected) for axis in view.titles] == [
        (COLS, ["Tarv X", "Tarv Y"], "Tarv X")
    ]
    assert isinstance(tm1.views.get(CUBE, NATIVE), NativeView)


def test_an_mdx_view_is_read_back_as_it_was_made(views):
    tm1 = views
    view = tm1.views.get_mdx_view(CUBE, BY_MDX)
    assert (view.name, view.cube, view.mdx) == (BY_MDX, CUBE, VIEW_MDX)
    assert isinstance(tm1.views.get(CUBE, BY_MDX), MDXView)


def test_a_view_that_does_not_exist_is_not_found(views):
    tm1 = views
    refused(lambda: tm1.views.get_native_view(CUBE, "Skar Missing"), 404)
    refused(lambda: tm1.views.delete(CUBE, "Skar Missing"), 404)
    refused(lambda: tm1.cells.execute_view(CUBE, "Skar Missing", private=False), 404)
    with pytest.raises(TM1pyRestException) as twice:
        tm1.views.create(MDXView(CUBE, BY_MDX, VIEW_MDX), private=False)
    assert twice.value.status_code in (400, 409) and "already exists" in str(twice.value)


def test_execute_view(views):
    tm1 = views
    native = tm1.cells.execute_view(CUBE, NATIVE, private=False)
    assert dict(native) == {
        cell("Brin A", "Tarv X", "Glem Units"): {"Value": 5},
        cell("Brin A", "Tarv X", "Glem Rate"): {"Value": 1.5},
        cell("Brin B", "Tarv X", "Glem Units"): {"Value": 7},
        cell("Brin B", "Tarv X", "Glem Rate"): {"Value": None},
        cell("Brin Total", "Tarv X", "Glem Units"): {"Value": 12},
        cell("Brin Total", "Tarv X", "Glem Rate"): {"Value": 1.5},
    }
    by_mdx = tm1.cells.execute_view(CUBE, BY_MDX, private=False)
    assert dict(by_mdx) == {
        cell("Brin A", "Tarv All", "Glem Units"): {"Value": 5},
        cell("Brin Total", "Tarv All", "Glem Units"): {"Value": 23},
    }


def test_execute_view_with_its_options(views):
    tm1 = views
    got = tm1.cells.execute_view(
        CUBE, NATIVE, private=False, cell_properties=["Value", "Consolidated"], skip_zeros=True, element_unique_names=False
    )
    assert dict(got) == {
        ("Brin A", "Tarv X", "Glem Units"): {"Ordinal": 0, "Value": 5, "Consolidated": False},
        ("Brin A", "Tarv X", "Glem Rate"): {"Ordinal": 1, "Value": 1.5, "Consolidated": False},
        ("Brin B", "Tarv X", "Glem Units"): {"Ordinal": 2, "Value": 7, "Consolidated": False},
        ("Brin Total", "Tarv X", "Glem Units"): {"Ordinal": 4, "Value": 12, "Consolidated": True},
        ("Brin Total", "Tarv X", "Glem Rate"): {"Ordinal": 5, "Value": 1.5, "Consolidated": True},
    }
    top = tm1.cells.execute_view(CUBE, NATIVE, private=False, top=2, skip=4)
    assert [c["Value"] for c in top.values()] == [12, 1.5]
    leaves = tm1.cells.execute_view(CUBE, NATIVE, private=False, skip_consolidated_cells=True, skip_cell_properties=True)
    assert list(leaves.values()) == [5, 1.5, 7, None]


def test_execute_view_async(views):
    tm1 = views
    assert [c["Value"] for c in tm1.cells.execute_view_async(CUBE, NATIVE, private=False, max_workers=2).values()] == NATIVE_VALUES
    assert [c["Value"] for c in tm1.cells.execute_view_async(CUBE, BY_MDX, private=False).values()] == MDX_VALUES


def test_execute_view_raw(views):
    tm1 = views
    raw = tm1.cells.execute_view_raw(CUBE, NATIVE, private=False)
    assert [axis["Cardinality"] for axis in raw["Axes"]] == [2, 3, 1]
    columns, rows, titles = raw["Axes"]
    assert [t["Members"][0]["Name"] for t in columns["Tuples"]] == ["Glem Units", "Glem Rate"]
    assert [t["Members"][0]["Name"] for t in rows["Tuples"]] == ["Brin A", "Brin B", "Brin Total"]
    assert [t["Members"][0]["Name"] for t in titles["Tuples"]] == ["Tarv X"]
    assert raw["Cells"] == [{"Value": v} for v in NATIVE_VALUES]
    assert raw["Cube"]["Name"] == CUBE
    by_mdx = tm1.cells.execute_view_raw(CUBE, BY_MDX, private=False, member_properties=["UniqueName"])
    assert by_mdx["Axes"][2]["Tuples"][0]["Members"] == [{"UniqueName": member(COLS, "Tarv All")}]
    assert by_mdx["Cells"] == [{"Value": 5}, {"Value": 23}]


def test_execute_view_values(views):
    tm1 = views
    assert list(tm1.cells.execute_view_values(CUBE, NATIVE, private=False)) == NATIVE_VALUES
    assert list(tm1.cells.execute_view_values(CUBE, BY_MDX, private=False)) == MDX_VALUES


def test_execute_view_rows_and_values(views):
    tm1 = views
    assert dict(tm1.cells.execute_view_rows_and_values(CUBE, NATIVE, private=False)) == {
        (member(ROWS, "Brin A"),): [5, 1.5],
        (member(ROWS, "Brin B"),): [7, None],
        (member(ROWS, "Brin Total"),): [12, 1.5],
    }
    assert dict(tm1.cells.execute_view_rows_and_values(CUBE, BY_MDX, private=False, element_unique_names=False)) == {
        ("Brin A",): [5],
        ("Brin Total",): [23],
    }
    assert set(tm1.cells.execute_view_rows_and_values_string_set(CUBE, NATIVE, private=False)) == {"Brin A", "Brin B", "Brin Total"}


def test_execute_view_csv(views):
    tm1 = views
    assert tm1.cells.execute_view_csv(CUBE, NATIVE, private=False).split("\r\n") == [
        "Brindlow,Glemmick,Value",
        "Brin A,Glem Units,5",
        "Brin A,Glem Rate,1.5",
        "Brin B,Glem Units,7",
        "Brin Total,Glem Units,12",
        "Brin Total,Glem Rate,1.5",
    ]
    assert tm1.cells.execute_view_csv(CUBE, BY_MDX, private=False, value_separator=";").split("\r\n") == [
        "Brindlow;Glemmick;Value",
        "Brin A;Glem Units;5",
        "Brin Total;Glem Units;23",
    ]
    with_empty = tm1.cells.execute_view_csv(CUBE, NATIVE, private=False, skip_zeros=False)
    assert with_empty.split("\r\n")[4] == "Brin B,Glem Rate,"


@needs_pandas
@pytest.mark.xfail(strict=True, raises=KeyError, reason=GAP_PROCESS_RESULT)
def test_execute_view_csv_through_a_file(views):
    tm1 = views
    got = tm1.cells.execute_view_csv(CUBE, NATIVE, private=False, use_blob=True)
    assert got.split("\r\n")[:6] == [
        '"Brindlow","Glemmick","Value"',
        '"Brin A","Glem Units","5"',
        '"Brin A","Glem Rate","1.5"',
        '"Brin B","Glem Units","7"',
        '"Brin Total","Glem Units","12"',
        '"Brin Total","Glem Rate","1.5"',
    ]
    assert got.count("\r\n") == 6


def test_execute_view_elements_value_dict_and_cellcount(views):
    tm1 = views
    assert tm1.cells.execute_view_elements_value_dict(CUBE, NATIVE, private=False) == {
        "Brin A|Glem Units": "5",
        "Brin A|Glem Rate": "1.5",
        "Brin B|Glem Units": "7",
        "Brin Total|Glem Units": "12",
        "Brin Total|Glem Rate": "1.5",
    }
    assert tm1.cells.execute_view_cellcount(CUBE, NATIVE, private=False) == 6
    assert tm1.cells.execute_view_cellcount(CUBE, BY_MDX, private=False) == 2


def test_execute_view_ui_array_and_dygraph(views):
    tm1 = views
    array = tm1.cells.execute_view_ui_array(CUBE, NATIVE, private=False)
    assert [t["name"] for t in array["titles"]] == ["Tarv X"]
    assert array["cells"] == {"Page": {"Brin A": [5.0, 1.5], "Brin B": [7.0, 0.0], "Brin Total": [12.0, 1.5]}}
    dygraph = tm1.cells.execute_view_ui_dygraph(CUBE, BY_MDX, private=False)
    assert [t["name"] for t in dygraph["titles"]] == ["Tarv All"]
    assert dygraph["cells"] == {"Page": [["Glem Units", 5.0, 23.0]]}


def test_a_cellset_is_made_from_a_view(views):
    tm1 = views
    cellset = tm1.cells.create_cellset_from_view(CUBE, NATIVE, private=False)
    assert list(tm1.cells.extract_cellset_values(cellset)) == NATIVE_VALUES
    with pytest.warns(PendingDeprecationWarning):
        assert [c["Value"] for c in tm1.cells.get_view_content(CUBE, BY_MDX, private=False).values()] == MDX_VALUES


def test_a_view_shows_what_is_written_after_it_was_made(views):
    tm1 = views
    tm1.cells.write_value(20, CUBE, ("Brin B", "Tarv X", "Glem Units"))
    tm1.cells.write_value(4, CUBE, ("Brin B", "Tarv Y", "Glem Units"))
    # Brin B at Tarv X is 20 now, the total 5 + 20; at Tarv All 5 + 20 + 4 + 11.
    assert list(tm1.cells.execute_view_values(CUBE, NATIVE, private=False)) == [5, 1.5, 20, None, 25, 1.5]
    assert list(tm1.cells.execute_view_values(CUBE, BY_MDX, private=False)) == [5, 40]


def test_a_private_view_is_the_users_own(views):
    tm1 = views
    assert tm1.views.create(MDXView(CUBE, MINE, VIEW_MDX), private=True).status_code == 201
    assert tm1.views.exists(CUBE, MINE) == (True, False)
    assert tm1.views.get_all_names(CUBE) == ([MINE], [NATIVE, BY_MDX])
    assert list(tm1.cells.execute_view_values(CUBE, MINE, private=True)) == MDX_VALUES
    # It is not among the public ones.
    refused(lambda: tm1.cells.execute_view_values(CUBE, MINE, private=False), 404)
    assert tm1.views.get_mdx_view(CUBE, MINE, private=True).mdx == VIEW_MDX
    assert tm1.views.delete(CUBE, MINE, private=True).status_code == 204
    assert tm1.views.exists(CUBE, MINE) == (False, False)


def test_a_private_native_view_is_executed(views):
    tm1 = views
    assert tm1.views.create(native_view(MINE), private=True).status_code == 201
    assert list(tm1.cells.execute_view_values(CUBE, MINE, private=True)) == NATIVE_VALUES
    assert tm1.views.get_native_view(CUBE, MINE, private=True).titles[0].selected == "Tarv X"
    tm1.views.delete(CUBE, MINE, private=True)


def test_a_native_view_is_changed(views):
    tm1 = views
    view = tm1.views.get_native_view(CUBE, NATIVE)
    view.suppress_empty_rows = True
    view.substitute_title(dimension=COLS, element="Tarv Y")
    assert tm1.views.update(view, private=False).ok
    again = tm1.views.get_native_view(CUBE, NATIVE)
    assert again.suppress_empty_rows is True and again.titles[0].selected == "Tarv Y"
    # At Tarv Y nothing is in Brin A and Brin B; the total has Brin C's 11.
    # The rows that are empty are left out now.
    assert dict(tm1.cells.execute_view(CUBE, NATIVE, private=False, skip_cell_properties=True, element_unique_names=False)) == {
        ("Brin Total", "Tarv Y", "Glem Units"): 11,
        ("Brin Total", "Tarv Y", "Glem Rate"): None,
    }


def test_an_mdx_view_is_changed(views):
    tm1 = views
    other = f"SELECT {a_set(ROWS, 'Brin C')} ON ROWS, {a_set(MEASURES, 'Glem Units')} ON COLUMNS FROM [{CUBE}] WHERE ({member(COLS, 'Tarv Y')})"
    assert tm1.views.update(MDXView(CUBE, BY_MDX, other), private=False).ok
    assert tm1.views.get_mdx_view(CUBE, BY_MDX).mdx == other
    assert list(tm1.cells.execute_view_values(CUBE, BY_MDX, private=False)) == [11]


def test_update_or_create_of_a_view(views):
    tm1 = views
    assert tm1.views.update_or_create(MDXView(CUBE, "Skar Other", VIEW_MDX), private=False).status_code == 201
    assert tm1.views.get_all_names(CUBE) == ([], [NATIVE, BY_MDX, "Skar Other"])
    narrower = f"SELECT {a_set(ROWS, 'Brin B')} ON ROWS, {a_set(MEASURES, 'Glem Units')} ON COLUMNS FROM [{CUBE}] WHERE ({member(COLS, 'Tarv X')})"
    assert tm1.views.update_or_create(MDXView(CUBE, "Skar Other", narrower), private=False).ok
    assert list(tm1.cells.execute_view_values(CUBE, "Skar Other", private=False)) == [7]


def test_views_are_deleted(views):
    tm1 = views
    assert tm1.views.delete(CUBE, NATIVE, private=False).status_code == 204
    assert tm1.views.get_all_names(CUBE) == ([], [BY_MDX])
    assert tm1.views.delete(CUBE, BY_MDX, private=False).status_code == 204
    assert tm1.views.get_all_names(CUBE) == ([], [])
    refused(lambda: tm1.cells.execute_view_values(CUBE, NATIVE, private=False), 404)
    # The cube's cells are as they were.
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv All,Glem Units") == 23


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=GAP_FILTER_ISOF)
def test_the_native_views_that_use_a_subset_are_found(views):
    tm1 = views
    assert tm1.views.search_subset_in_native_views(dimension_name=ROWS, subset_name="Skar Missing", cube_name=CUBE) == ([], [])
