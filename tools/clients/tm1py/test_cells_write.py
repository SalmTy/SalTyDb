"""Writing cells by every route TM1py has that does not take a data frame
(those are in test_cells_dataframes.py): one value, a set of values through a
cellset, through tm1.Update with spreading, through a process, through a
file, in parallel; then spreading against a reference, and clearing.

The model and its numbers are described in test_cells_cubes.py. After each
write the leaf cells are read back and compared whole, so that a write that
touches a cell it should not is seen.
"""

import json

import pytest
from TM1py.Exceptions import TM1pyRestException, TM1pyTimeout

from conftest import connect
from test_cells_cubes import (  # noqa: F401
    COLS,
    CUBE,
    DIMENSIONS,
    GAP_ASYNC_NO_CONTENT,
    GAP_COMPACT_ACCEPT,
    GAP_MEASURES_DIMENSION,
    GAP_PROCESS_RESULT,
    MEASURE_TYPES,
    MEASURES,
    ROWS,
    SEED,
    a_set,
    leaves,
    member,
    model,
    needs_pandas,
    refused,
)

GAP_CELLSET_UPDATE = (
    "server gap: POST Cellsets('id')/tm1.Update with {\"BeginOrdinal\":0,\"Value\":\"RP30\","
    "\"ReferenceCell@odata.bind\":[...],\"ReferenceCube@odata.bind\":\"Cubes('Skarrow')\"} is answered 404 "
    "\"'tm1.Update' is not a property or action of Cellset.\"; TM1py spreads against a reference and clears "
    "that way (CellService.relative_proportional_spread, clear_spread, _post_against_cellset)"
)

GAP_LOGGING_DEFAULT = (
    "difference, small: the LOGGING property of a new cube in }CubeProperties reads \"\" (TM1 logs a new "
    "cube's changes unless told not to; its value there was not read from a reference server in this work), "
    "so TM1py's transaction_log_is_active, which compares it with \"YES\", says False for a cube nobody has "
    "touched. The property is stored only on this server (docs/security.md: every change is always logged), "
    "so \"YES\" would be the true answer; whether to say so is the owner's to decide"
)



def changed(**cells):
    """The model's numbers with these cells changed ("A/X/Units" for Brin A, Tarv X, Glem Units; None takes one out)."""
    now = dict(SEED)
    for key, value in cells.items():
        row, col, measure = key.split("_")
        name = (f"Brin {row}", f"Tarv {col}", f"Glem {measure}")
        if value is None:
            now.pop(name, None)
        else:
            now[name] = value
    return now


# ------------------------------------------------------------------ one value


def test_write_value(model):
    tm1 = model
    assert tm1.cells.write_value(8, CUBE, ("Brin B", "Tarv Y", "Glem Units")).status_code == 204
    assert tm1.cells.write_value(2.25, CUBE, ("Brin A", "Tarv X", "Glem Rate")).status_code == 204
    assert tm1.cells.write_value("second", CUBE, ("Brin C", "Tarv Y", "Glem Note"), dimensions=DIMENSIONS).status_code == 204
    assert leaves(tm1) == changed(B_Y_Units=8, A_X_Rate=2.25, C_Y_Note="second")
    # 5 + 7 at Tarv X, 8 + 11 at Tarv Y.
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv All,Glem Units") == 31


def test_write_value_empties_a_cell(model):
    tm1 = model
    # (TM1py sends "" for a zero and for an empty text.)
    tm1.cells.write_value(0, CUBE, ("Brin A", "Tarv X", "Glem Units"))
    tm1.cells.write_value("", CUBE, ("Brin A", "Tarv X", "Glem Note"))
    assert leaves(tm1) == changed(A_X_Units=None, A_X_Note=None)
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv X,Glem Units") == 7


def test_write_value_to_an_element_that_does_not_exist_is_refused(model):
    tm1 = model
    said = refused(lambda: tm1.cells.write_value(1, CUBE, ("Brin Z", "Tarv X", "Glem Units")), 404)
    assert "Brin Z" in said
    assert leaves(tm1) == SEED


# ------------------------------------------------------- through a cellset


def test_write(model):
    tm1 = model
    cells = {
        ("Brin A", "Tarv X", "Glem Units"): 50,
        ("Brin B", "Tarv Y", "Glem Units"): 3,
        ("Brin C", "Tarv X", "Glem Rate"): 0.125,
        ("Brin C", "Tarv X", "Glem Note"): "third",
    }
    assert tm1.cells.write(CUBE, cells) is None
    assert leaves(tm1) == changed(A_X_Units=50, B_Y_Units=3, C_X_Rate=0.125, C_X_Note="third")
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv All,Glem Units") == 71


def test_write_with_the_dimensions_given_and_names_in_any_case(model):
    tm1 = model
    tm1.cells.write(CUBE, {("brin b", "TARV X", "GlemUnits"): 9}, dimensions=DIMENSIONS)
    assert leaves(tm1) == changed(B_X_Units=9)


def test_write_through_cellset(model):
    tm1 = model
    tm1.cells.write_through_cellset(CUBE, {("Brin C", "Tarv Y", "Glem Units"): 1, ("Brin C", "Tarv Y", "Glem Rate"): 4})
    assert leaves(tm1) == changed(C_Y_Units=1, C_Y_Rate=4)


def test_write_values_through_cellset_in_the_order_of_the_cells(model):
    tm1 = model
    # Two rows, two columns: the values go in by ordinal, row by row.
    mdx = (
        f"SELECT {a_set(ROWS, 'Brin A', 'Brin B')} ON ROWS, {a_set(MEASURES, 'Glem Units', 'Glem Rate')} ON COLUMNS "
        f"FROM [{CUBE}] WHERE ({member(COLS, 'Tarv Y')})"
    )
    tm1.cells.write_values_through_cellset(mdx, [1, 2, 3, 4])
    assert leaves(tm1) == changed(A_Y_Units=1, A_Y_Rate=2, B_Y_Units=3, B_Y_Rate=4)


def test_a_cellset_is_updated_by_hand(model):
    tm1 = model
    mdx = f"SELECT {a_set(ROWS, 'Brin A', 'Brin B')} ON 0 FROM [{CUBE}] WHERE ({member(COLS, 'Tarv X')},{member(MEASURES, 'Glem Units')})"
    cellset = tm1.cells.create_cellset(mdx)
    assert tm1.cells.update_cellset(cellset, [6, 8], delete_cellset=False).status_code == 204
    assert leaves(tm1) == changed(A_X_Units=6, B_X_Units=8)
    # By design (docs/tm1-compatibility.md, "Cellsets are snapshots"): the cellset written
    # through keeps the values it was made with; a new query shows the new ones.
    assert list(tm1.cells.extract_cellset_values(cellset)) == [5, 7]
    assert list(tm1.cells.execute_mdx_values(mdx)) == [6, 8]


def test_write_leaves_out_the_cells_that_cannot_be_written_when_asked(model):
    tm1 = model
    cells = {("Brin A", "Tarv X", "Glem Units"): 3, ("Brin Total", "Tarv X", "Glem Units"): 99}
    tm1.cells.write(CUBE, cells, skip_non_updateable=True)
    # The consolidation is left out; only Brin A is written: 3 + 7.
    assert leaves(tm1) == changed(A_X_Units=3)
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv X,Glem Units") == 10


def test_write_to_an_element_that_does_not_exist_is_refused(model):
    tm1 = model
    refused(lambda: tm1.cells.write(CUBE, {("Brin Z", "Tarv X", "Glem Units"): 1}), 400)
    assert leaves(tm1) == SEED


@pytest.mark.xfail(strict=True, raises=KeyError, reason=GAP_COMPACT_ACCEPT)
def test_write_adding_to_what_is_there(model):
    tm1 = model
    # (TM1py reads the cells in the compact form first, then writes the sums.)
    tm1.cells.write(CUBE, {("Brin A", "Tarv X", "Glem Units"): 2, ("Brin B", "Tarv Y", "Glem Units"): 4}, increment=True)
    assert leaves(tm1) == changed(A_X_Units=7, B_Y_Units=4)


def test_the_requests_a_write_sends(model):
    """The writes by plain requests in the shapes TM1py sends them (seen by
    recording it): tm1.Update with one object and with a list, and a PATCH of
    a cellset's cells by ordinal."""
    tm1 = model

    def bound(row, col, measure):
        names = zip(DIMENSIONS, (row, col, measure))
        return [f"Dimensions('{d}')/Hierarchies('{d}')/Elements('{e}')" for d, e in names]

    one = {"Cells": [{"Tuple@odata.bind": bound("Brin B", "Tarv Y", "Glem Units")}], "Value": "8"}
    assert tm1.connection.POST(f"/Cubes('{CUBE}')/tm1.Update", data=json.dumps(one)).status_code == 204
    several = [
        {"Cells": [{"Tuple@odata.bind": bound("Brin A", "Tarv Y", "Glem Units")}], "Value": 2},
        {"Cells": [{"Tuple@odata.bind": bound("Brin A", "Tarv Y", "Glem Note")}], "Value": "fourth"},
    ]
    assert tm1.connection.POST(f"/Cubes('{CUBE}')/tm1.Update", data=json.dumps(several)).status_code == 204
    mdx = f"SELECT {a_set(ROWS, 'Brin C')} ON 0 FROM [{CUBE}] WHERE ({member(COLS, 'Tarv X')},{member(MEASURES, 'Glem Rate')})"
    cellset = tm1.connection.POST("/ExecuteMDX", data=json.dumps({"MDX": mdx})).json()["ID"]
    patch = tm1.connection.PATCH(f"/Cellsets('{cellset}')/Cells", data=json.dumps([{"Ordinal": 0, "Value": 0.5}]))
    assert patch.status_code == 204
    assert tm1.connection.DELETE(f"/Cellsets('{cellset}')").status_code == 204
    assert leaves(tm1) == changed(B_Y_Units=8, A_Y_Units=2, A_Y_Note="fourth", C_X_Rate=0.5)


# ------------------------------------------------- tm1.Update and spreading


def test_write_values(model):
    tm1 = model
    cells = {("Brin B", "Tarv Y", "Glem Units"): 2, ("Brin B", "Tarv Y", "Glem Note"): "fifth", ("Brin A", "Tarv X", "Glem Rate"): 0.75}
    tm1.cells.write_values(CUBE, cells)
    assert leaves(tm1) == changed(B_Y_Units=2, B_Y_Note="fifth", A_X_Rate=0.75)
    tm1.cells.write_values(CUBE, {("Brin C", "Tarv X", "Glem Units"): 1}, dimensions=DIMENSIONS)
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv X,Glem Units") == 13


def test_write_values_spreads_a_value_over_a_consolidation_in_proportion(model):
    tm1 = model
    # Units of Brin Total at Tarv X are 5 and 7 (12): 24 over them in proportion is 10 and 14.
    tm1.cells.write_values(CUBE, {("Brin Total", "Tarv X", "Glem Units"): "P24"})
    assert leaves(tm1) == changed(A_X_Units=10, B_X_Units=14)
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv X,Glem Units") == 24


def test_write_values_spreads_over_two_consolidated_dimensions(model):
    tm1 = model
    # 5, 7 and 11 (23): 46 in proportion is 10, 14 and 22.
    tm1.cells.write_values(CUBE, {("Brin Total", "Tarv All", "Glem Units"): "P46"})
    assert leaves(tm1) == changed(A_X_Units=10, B_X_Units=14, C_Y_Units=22)


def test_write_values_spreads_adding_and_subtracting(model):
    tm1 = model
    # 6 in proportion to 5 and 7 is 2.5 and 3.5: added, then taken away twice.
    tm1.cells.write_values(CUBE, {("Brin Total", "Tarv X", "Glem Units"): "P+6"})
    assert leaves(tm1) == changed(A_X_Units=7.5, B_X_Units=10.5)
    tm1.cells.write_values(CUBE, {("Brin Total", "Tarv X", "Glem Units"): "P~6"})
    assert leaves(tm1) == SEED
    tm1.cells.write_values(CUBE, {("Brin Total", "Tarv X", "Glem Units"): "P~6"})
    assert leaves(tm1) == changed(A_X_Units=2.5, B_X_Units=3.5)


def test_write_values_changes_a_consolidation_by_a_percentage(model):
    tm1 = model
    # 50 % of 5 and of 7.
    tm1.cells.write_values(CUBE, {("Brin Total", "Tarv X", "Glem Units"): "P%50"})
    assert leaves(tm1) == changed(A_X_Units=2.5, B_X_Units=3.5)


def test_write_values_clears_a_consolidation(model):
    tm1 = model
    tm1.cells.write_values(CUBE, {("Brin Total", "Tarv X", "Glem Units"): "C"})
    assert leaves(tm1) == changed(A_X_Units=None, B_X_Units=None)
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv All,Glem Units") == 11


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=GAP_CELLSET_UPDATE)
def test_relative_proportional_spread(model):
    tm1 = model
    # 30 over Rate of Brin Total at Tarv Y, in the proportions of Units at Tarv X (5 : 7 : 0).
    target = [member(ROWS, "Brin Total"), member(COLS, "Tarv Y"), member(MEASURES, "Glem Rate")]
    reference = [member(ROWS, "Brin Total"), member(COLS, "Tarv X"), member(MEASURES, "Glem Units")]
    assert tm1.cells.relative_proportional_spread(30, CUBE, target, reference).ok
    assert leaves(tm1) == changed(A_Y_Rate=12.5, B_Y_Rate=17.5)


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=GAP_CELLSET_UPDATE)
def test_clear_spread(model):
    tm1 = model
    target = [member(ROWS, "Brin Total"), member(COLS, "Tarv X"), member(MEASURES, "Glem Units")]
    assert tm1.cells.clear_spread(CUBE, target).ok
    assert leaves(tm1) == changed(A_X_Units=None, B_X_Units=None)


# -------------------------------------------------------- through a process


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=GAP_MEASURES_DIMENSION)
def test_write_through_a_process(model):
    tm1 = model
    tm1.cells.write(CUBE, {("Brin C", "Tarv X", "Glem Rate"): 0.25, ("Brin C", "Tarv X", "Glem Note"): "sixth"}, use_ti=True)
    assert leaves(tm1) == changed(C_X_Rate=0.25, C_X_Note="sixth")


@pytest.mark.xfail(strict=True, raises=KeyError, reason=GAP_PROCESS_RESULT)
def test_write_through_a_process_told_the_measures(model):
    tm1 = model
    cells = {("Brin C", "Tarv X", "Glem Rate"): 0.25, ("Brin C", "Tarv X", "Glem Note"): "sixth"}
    tm1.cells.write(CUBE, cells, use_ti=True, measure_dimension_elements=MEASURE_TYPES)
    assert leaves(tm1) == changed(C_X_Rate=0.25, C_X_Note="sixth")


@pytest.mark.xfail(strict=True, raises=KeyError, reason=GAP_PROCESS_RESULT)
def test_write_through_a_process_adding_to_what_is_there(model):
    tm1 = model
    cells = {("Brin A", "Tarv X", "Glem Units"): 2, ("Brin B", "Tarv Y", "Glem Units"): 4}
    tm1.cells.write_through_unbound_process(CUBE, cells, increment=True, measure_dimension_elements=MEASURE_TYPES)
    assert leaves(tm1) == changed(A_X_Units=7, B_Y_Units=4)


# ------------------------------------------------------------ through a file


@needs_pandas
@pytest.mark.xfail(strict=True, raises=KeyError, reason=GAP_PROCESS_RESULT)
def test_write_through_a_file(model):
    tm1 = model
    cells = {("Brin C", "Tarv Y", "Glem Rate"): 6.5, ("Brin C", "Tarv Y", "Glem Note"): "seventh", ("Brin A", "Tarv X", "Glem Units"): 9}
    tm1.cells.write(CUBE, cells, use_blob=True)
    assert leaves(tm1) == changed(C_Y_Rate=6.5, C_Y_Note="seventh", A_X_Units=9)
    # The file TM1py put on the server is taken away again.
    assert [name for name in tm1.files.get_all_names() if name.startswith("tm1py.")] == []


@needs_pandas
@pytest.mark.xfail(strict=True, raises=KeyError, reason=GAP_PROCESS_RESULT)
def test_write_through_a_file_adding_to_what_is_there(model):
    tm1 = model
    tm1.cells.write(CUBE, {("Brin A", "Tarv X", "Glem Units"): 2, ("Brin B", "Tarv Y", "Glem Units"): 4}, use_blob=True, increment=True)
    assert leaves(tm1) == changed(A_X_Units=7, B_Y_Units=4)


@needs_pandas
@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=GAP_MEASURES_DIMENSION)
def test_write_async(model):
    tm1 = model
    cells = {("Brin A", "Tarv Y", "Glem Rate"): 2, ("Brin B", "Tarv Y", "Glem Rate"): 4, ("Brin C", "Tarv Y", "Glem Rate"): 8}
    tm1.cells.write_async(CUBE, cells, slice_size=1, max_workers=3)
    assert leaves(tm1) == changed(A_Y_Rate=2, B_Y_Rate=4, C_Y_Rate=8)


@needs_pandas
@pytest.mark.xfail(strict=True, raises=KeyError, reason=GAP_PROCESS_RESULT)
def test_write_async_told_the_measures(model):
    tm1 = model
    cells = {("Brin A", "Tarv Y", "Glem Rate"): 2, ("Brin B", "Tarv Y", "Glem Rate"): 4, ("Brin C", "Tarv Y", "Glem Rate"): 8}
    # (Three files, three processes, at the same time. It always goes through a file.)
    tm1.cells.write_async(CUBE, cells, slice_size=1, max_workers=3, measure_dimension_elements=MEASURE_TYPES)
    assert leaves(tm1) == changed(A_Y_Rate=2, B_Y_Rate=4, C_Y_Rate=8)


# ------------------------------------------------------------------ clearing


@pytest.mark.xfail(strict=True, raises=KeyError, reason=GAP_PROCESS_RESULT)
def test_clear_with_mdx(model):
    tm1 = model
    mdx = f"SELECT {a_set(ROWS, 'Brin A')} ON 0 FROM [{CUBE}] WHERE ({member(COLS, 'Tarv X')},{member(MEASURES, 'Glem Units')})"
    tm1.cells.clear_with_mdx(CUBE, mdx)
    assert leaves(tm1) == changed(A_X_Units=None)
    # The view TM1py made for it is gone.
    assert tm1.views.get_all_names(CUBE) == ([], [])


@pytest.mark.xfail(strict=True, raises=KeyError, reason=GAP_PROCESS_RESULT)
def test_clear_by_a_set_for_each_dimension(model):
    tm1 = model
    # Brin A everywhere: its Units, its Rate and its text.
    tm1.cells.clear(CUBE, brindlow=a_set(ROWS, "Brin A"))
    assert leaves(tm1) == changed(A_X_Units=None, A_X_Rate=None, A_X_Note=None)
    tm1.cells.clear(CUBE, brindlow=a_set(ROWS, "Brin C"), glemmick=a_set(MEASURES, "Glem Rate"))
    assert leaves(tm1) == changed(A_X_Units=None, A_X_Rate=None, A_X_Note=None)
    tm1.cells.clear(CUBE, tarvesh=a_set(COLS, "Tarv Y"))
    assert leaves(tm1) == {("Brin B", "Tarv X", "Glem Units"): 7}


# ------------------------------------------- change sets and the change log


def test_change_sets_are_not_served(model):
    """By design, not a gap: a change set groups the entries of TM1's stored
    transaction log so that they can be undone together. The server keeps no
    stored change log (TransactionLogEntries is read from the write-ahead
    log), so BeginChangeSet, EndChangeSet and UndoChangeSet are not there,
    and a write that asks for one is refused before anything is written.
    """
    tm1 = model
    refused(lambda: tm1.cells.begin_changeset(), 404)
    refused(lambda: tm1.cells.write(CUBE, {("Brin A", "Tarv X", "Glem Units"): 1}, use_changeset=True), 404)
    assert leaves(tm1) == SEED


def test_logging_of_a_cube_is_switched_off_and_on_around_a_write(model):
    tm1 = model
    assert tm1.cells.deactivate_transactionlog(CUBE).status_code == 204
    assert tm1.cells.transaction_log_is_active(CUBE) is False
    assert tm1.cells.activate_transactionlog(CUBE).status_code == 204
    assert tm1.cells.transaction_log_is_active(CUBE) is True
    # The same around a write, as TM1py does it when asked.
    tm1.cells.write(CUBE, {("Brin B", "Tarv Y", "Glem Units"): 6}, deactivate_transaction_log=True)
    assert tm1.cells.transaction_log_is_active(CUBE) is False
    tm1.cells.write(CUBE, {("Brin B", "Tarv Y", "Glem Units"): 7}, reactivate_transaction_log=True)
    assert tm1.cells.transaction_log_is_active(CUBE) is True
    assert leaves(tm1) == changed(B_Y_Units=7)


@pytest.mark.xfail(strict=True, reason=GAP_LOGGING_DEFAULT)
def test_a_new_cube_says_that_its_changes_are_logged(model):
    assert model.cells.transaction_log_is_active(CUBE) is True


# ----------------------------------------------------------------- async mode


@pytest.mark.xfail(strict=True, raises=TM1pyTimeout, reason=GAP_ASYNC_NO_CONTENT)
def test_a_write_in_async_requests_mode(model, server):
    # (The timeout is there so that the scenario ends: TM1py has none of its own.)
    tm1 = connect(server, async_requests_mode=True, timeout=3)
    try:
        tm1.cells.write_value(8, CUBE, ("Brin B", "Tarv Y", "Glem Units"))
        tm1.cells.write(CUBE, {("Brin A", "Tarv X", "Glem Units"): 6})
    finally:
        tm1.logout()
    assert leaves(model) == changed(B_Y_Units=8, A_X_Units=6)
