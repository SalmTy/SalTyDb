"""Sandboxes: made, written into, read, discarded, merged, published, deleted.

The model and its numbers are described in test_cells_cubes.py.
"""

import pytest
from TM1py import Sandbox
from TM1py.Exceptions import TM1pyRestException

from test_cells_cubes import COLS, CUBE, MEASURES, ROWS, SEED, a_set, leaves, member, model, refused  # noqa: F401

BOX, OTHER = "Skar Box", "Skar Box Two"

GAP_SANDBOX_DIMENSION_FLAG = (
    "server gap: POST Sandboxes {\"Name\":\"Skar Box\",\"IncludeInSandboxDimension\":true} is answered 201 with "
    "\"IncludeInSandboxDimension\":false, and PATCH Sandboxes('Skar Box') is answered 405 \"This resource does "
    "not take PATCH requests.\"; TM1py sets the flag in both (SandboxService.create, SandboxService.update)"
)
GAP_SANDBOX_LOAD = (
    "server gap: POST Sandboxes('Skar Box')/tm1.Unload and tm1.Load are answered 404 \"'tm1.Unload' is not a "
    "property or action of Sandbox.\" (SandboxService.unload, SandboxService.load); the sandbox reads "
    "\"IsLoaded\": true"
)


@pytest.fixture
def boxes(model):
    """The model, and no sandbox of these names before or after."""
    tm1 = model

    def remove():
        for name in (BOX, OTHER):
            if tm1.sandboxes.exists(name):
                tm1.sandboxes.delete(name)

    remove()
    yield tm1
    remove()


def test_a_sandbox_is_made_listed_and_deleted(boxes):
    tm1 = boxes
    assert not tm1.sandboxes.exists(BOX)
    assert BOX not in tm1.sandboxes.get_all_names()
    assert tm1.sandboxes.create(Sandbox(BOX, False)).status_code == 201
    assert tm1.sandboxes.exists(BOX)
    assert tm1.cells.sandbox_exists(BOX)
    assert BOX in tm1.sandboxes.get_all_names()
    box = tm1.sandboxes.get(BOX)
    assert (box.name, box.include_in_sandbox_dimension) == (BOX, False)
    assert BOX in [b.name for b in tm1.sandboxes.get_all()]
    refused(lambda: tm1.sandboxes.create(Sandbox(BOX, False)), 400)
    assert tm1.sandboxes.delete(BOX).status_code == 204
    assert not tm1.sandboxes.exists(BOX)
    refused(lambda: tm1.sandboxes.delete(BOX), 404)
    refused(lambda: tm1.sandboxes.get(BOX), 404)


def test_writes_into_a_sandbox_are_seen_there_only(boxes):
    tm1 = boxes
    tm1.sandboxes.create(Sandbox(BOX, False))
    # By each write route that takes a sandbox.
    tm1.cells.write_value(50, CUBE, ("Brin A", "Tarv X", "Glem Units"), sandbox_name=BOX)
    tm1.cells.write(CUBE, {("Brin B", "Tarv Y", "Glem Units"): 9}, sandbox_name=BOX)
    tm1.cells.write_values(CUBE, {("Brin C", "Tarv X", "Glem Note"): "boxed"}, sandbox_name=BOX)
    inside = {
        **SEED,
        ("Brin A", "Tarv X", "Glem Units"): 50,
        ("Brin B", "Tarv Y", "Glem Units"): 9,
        ("Brin C", "Tarv X", "Glem Note"): "boxed",
    }
    assert leaves(tm1, sandbox_name=BOX) == inside
    assert leaves(tm1) == SEED
    # Consolidations inside: 50 + 7 + 9 + 11; outside as before.
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv All,Glem Units", sandbox_name=BOX) == 77
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv All,Glem Units") == 23
    # The other reads take the sandbox too.
    one = f"SELECT {a_set(ROWS, 'Brin A')} ON ROWS, {a_set(MEASURES, 'Glem Units')} ON COLUMNS FROM [{CUBE}] WHERE ({member(COLS, 'Tarv X')})"
    assert list(tm1.cells.execute_mdx_values(one, sandbox_name=BOX)) == [50]
    assert tm1.cells.execute_mdx_csv(one, sandbox_name=BOX).split("\r\n") == ["Brindlow,Glemmick,Value", "Brin A,Glem Units,50"]
    assert tm1.cells.get_values(CUBE, ["Brin A,Tarv X,Glem Units", "Brin B,Tarv Y,Glem Units"], sandbox_name=BOX) == [50, 9]
    assert tm1.cells.get_values(CUBE, ["Brin A,Tarv X,Glem Units", "Brin B,Tarv Y,Glem Units"]) == [5, None]


def test_spreading_in_a_sandbox(boxes):
    tm1 = boxes
    tm1.sandboxes.create(Sandbox(BOX, False))
    # 24 over 5 and 7 in proportion: 10 and 14, inside only.
    tm1.cells.write_values(CUBE, {("Brin Total", "Tarv X", "Glem Units"): "P24"}, sandbox_name=BOX)
    assert leaves(tm1, sandbox_name=BOX) == {**SEED, ("Brin A", "Tarv X", "Glem Units"): 10, ("Brin B", "Tarv X", "Glem Units"): 14}
    assert leaves(tm1) == SEED


def test_the_changes_of_a_sandbox_are_discarded(boxes):
    tm1 = boxes
    tm1.sandboxes.create(Sandbox(BOX, False))
    tm1.cells.write_value(50, CUBE, ("Brin A", "Tarv X", "Glem Units"), sandbox_name=BOX)
    assert tm1.sandboxes.reset(BOX).status_code == 204
    assert leaves(tm1, sandbox_name=BOX) == SEED
    assert tm1.sandboxes.exists(BOX)
    assert leaves(tm1) == SEED


def test_a_sandbox_is_published(boxes):
    tm1 = boxes
    tm1.sandboxes.create(Sandbox(BOX, False))
    tm1.cells.write_value(50, CUBE, ("Brin A", "Tarv X", "Glem Units"), sandbox_name=BOX)
    tm1.cells.write_value("out", CUBE, ("Brin B", "Tarv X", "Glem Note"), sandbox_name=BOX)
    assert tm1.sandboxes.publish(BOX).status_code == 204
    published = {**SEED, ("Brin A", "Tarv X", "Glem Units"): 50, ("Brin B", "Tarv X", "Glem Note"): "out"}
    assert leaves(tm1) == published
    assert leaves(tm1, sandbox_name=BOX) == published
    assert tm1.cells.get_value(CUBE, "Brin Total,Tarv All,Glem Units") == 68


def test_a_sandbox_is_merged_into_another(boxes):
    tm1 = boxes
    tm1.sandboxes.create(Sandbox(BOX, False))
    tm1.sandboxes.create(Sandbox(OTHER, False))
    tm1.cells.write_value(50, CUBE, ("Brin A", "Tarv X", "Glem Units"), sandbox_name=BOX)
    tm1.cells.write_value(70, CUBE, ("Brin B", "Tarv X", "Glem Units"), sandbox_name=OTHER)
    assert tm1.sandboxes.merge(BOX, OTHER, clean_after=False).status_code == 204
    # The target has both changes; the source its own; the base none.
    assert leaves(tm1, sandbox_name=OTHER) == {**SEED, ("Brin A", "Tarv X", "Glem Units"): 50, ("Brin B", "Tarv X", "Glem Units"): 70}
    assert leaves(tm1, sandbox_name=BOX) == {**SEED, ("Brin A", "Tarv X", "Glem Units"): 50}
    assert leaves(tm1) == SEED
    assert sorted(n for n in tm1.sandboxes.get_all_names() if n in (BOX, OTHER)) == [BOX, OTHER]


def test_a_sandbox_that_does_not_exist_is_refused(boxes):
    tm1 = boxes
    said = refused(lambda: tm1.cells.get_value(CUBE, "Brin A,Tarv X,Glem Units", sandbox_name="Skar Missing"), 400)
    assert "Skar Missing" in said
    with pytest.raises(TM1pyRestException):
        tm1.cells.write_value(1, CUBE, ("Brin A", "Tarv X", "Glem Units"), sandbox_name="Skar Missing")
    assert leaves(tm1) == SEED
    refused(lambda: tm1.sandboxes.publish("Skar Missing"), 404)


def test_deleting_a_sandbox_takes_its_changes_with_it(boxes):
    tm1 = boxes
    tm1.sandboxes.create(Sandbox(BOX, False))
    tm1.cells.write_value(50, CUBE, ("Brin A", "Tarv X", "Glem Units"), sandbox_name=BOX)
    tm1.sandboxes.delete(BOX)
    assert leaves(tm1) == SEED
    # Made again under the same name it starts from the base.
    tm1.sandboxes.create(Sandbox(BOX, False))
    assert leaves(tm1, sandbox_name=BOX) == SEED


@pytest.mark.xfail(strict=True, raises=AssertionError, reason=GAP_SANDBOX_DIMENSION_FLAG)
def test_a_sandbox_is_put_into_the_sandbox_dimension_when_made(boxes):
    tm1 = boxes
    tm1.sandboxes.create(Sandbox(BOX, True))
    assert tm1.sandboxes.get(BOX).include_in_sandbox_dimension is True


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=GAP_SANDBOX_DIMENSION_FLAG)
def test_a_sandbox_is_changed(boxes):
    tm1 = boxes
    tm1.sandboxes.create(Sandbox(BOX, False))
    assert tm1.sandboxes.update(Sandbox(BOX, True)).ok
    assert tm1.sandboxes.get(BOX).include_in_sandbox_dimension is True


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=GAP_SANDBOX_LOAD)
def test_a_sandbox_is_unloaded_and_loaded(boxes):
    tm1 = boxes
    tm1.sandboxes.create(Sandbox(BOX, False))
    tm1.cells.write_value(50, CUBE, ("Brin A", "Tarv X", "Glem Units"), sandbox_name=BOX)
    assert tm1.sandboxes.unload(BOX).ok
    assert tm1.sandboxes.load(BOX).ok
    assert tm1.cells.get_value(CUBE, "Brin A,Tarv X,Glem Units", sandbox_name=BOX) == 50
