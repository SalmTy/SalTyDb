"""Chores: create, read, list, run, activate, change, delete.

The model (made here, removed at the end): the cube Snarfle Tub over
Snarfle Slot (Slot A, Slot B) and Snarfle Gauge (Amount), and two processes:

    Snarfle Fill (pV, pS)  writes pV + the length of pS to Slot A
    Snarfle Bump (pBy)     writes Slot A + pBy to Slot B

Nearly everything TM1py does with a chore begins by reading it with
`$expand=Tasks($expand=*,Process($select=Name),Chore($select=Name))`, which
the server refuses: those scenarios are marked. What was stored is therefore
also read with a plain request, so that the stored chore itself is checked.
"""

import datetime

import pytest
from TM1py.Exceptions import TM1pyRestException
from TM1py.Objects import Chore, ChoreFrequency, ChoreStartTime, ChoreTask, Cube, Dimension, Element, Hierarchy, Process

from conftest import connect

SLOT, GAUGE, CUBE = "Snarfle Slot", "Snarfle Gauge", "Snarfle Tub"
NIGHTLY = "Snarfle Nightly"

TASKS_EXPAND = (
    "GET Chores('c')?$expand=Tasks($expand=*,Process($select=Name),Chore($select=Name)) is refused "
    "(400 \"'*' is not a navigation property of type 'ChoreTask'\"; without the * the same for 'Chore')"
)


@pytest.fixture(scope="module")
def tub(server):
    tm1 = connect(server)

    def remove():
        for name in tm1.chores.get_all_names():
            if name.startswith("Snarfle"):
                tm1.chores.delete(name)
        for name in tm1.processes.get_all_names():
            if name.startswith("Snarfle"):
                tm1.processes.delete(name)
        if tm1.cubes.exists(CUBE):
            tm1.cubes.delete(CUBE)
        for dimension in (SLOT, GAUGE):
            if tm1.dimensions.exists(dimension):
                tm1.dimensions.delete(dimension)

    remove()
    try:
        tm1.dimensions.create(
            Dimension(SLOT, [Hierarchy(SLOT, SLOT, [Element("Slot A", "Numeric"), Element("Slot B", "Numeric")])])
        )
        tm1.dimensions.create(Dimension(GAUGE, [Hierarchy(GAUGE, GAUGE, [Element("Amount", "Numeric")])]))
        tm1.cubes.create(Cube(CUBE, [SLOT, GAUGE]))
        fill = Process(
            name="Snarfle Fill", prolog_procedure=f"CellPutN(pV + LONG(pS), '{CUBE}', 'Slot A', 'Amount');"
        )
        fill.add_parameter("pV", "A value", 2)
        fill.add_parameter("pS", "A text", "dflt")
        tm1.processes.create(fill)
        bump = Process(
            name="Snarfle Bump",
            prolog_procedure=f"CellPutN(CellGetN('{CUBE}', 'Slot A', 'Amount') + pBy, '{CUBE}', 'Slot B', 'Amount');",
        )
        bump.add_parameter("pBy", "How much", 1)
        tm1.processes.create(bump)
        yield tm1
    finally:
        try:
            remove()
        finally:
            tm1.logout()


@pytest.fixture
def tm1(tub):
    """The signed-in client; no Snarfle chore is left and the cube is empty when the scenario is done."""
    yield tub
    for name in tub.chores.get_all_names():
        if name.startswith("Snarfle"):
            tub.chores.delete(name)
    tub.processes.execute_ti_code([f"CubeClearData('{CUBE}');"])


def nightly(active=False):
    return Chore(
        name=NIGHTLY,
        start_time=ChoreStartTime(2031, 3, 14, 6, 30, 15),
        dst_sensitivity=False,
        active=active,
        execution_mode=Chore.MULTIPLE_COMMIT,
        frequency=ChoreFrequency(days=1, hours=2, minutes=3, seconds=4),
        tasks=[
            ChoreTask(0, "Snarfle Fill", [{"Name": "pV", "Value": 30}, {"Name": "pS", "Value": "Wibble Text"}]),
            ChoreTask(1, "Snarfle Bump", [{"Name": "pBy", "Value": 1.5}]),
        ],
    )


def stored(tm1, name):
    """A chore as a plain request reads it (not a request of TM1py)."""
    return tm1.connection.GET(f"/Chores('{name}')?$expand=Tasks($expand=Process($select=Name))").json()


def amounts(tm1):
    return tm1.cells.get_value(CUBE, "Slot A,Amount"), tm1.cells.get_value(CUBE, "Slot B,Amount")


def test_a_chore_is_created_listed_and_deleted(tm1):
    assert not tm1.chores.exists(NIGHTLY)
    assert tm1.chores.create(nightly()).status_code == 201
    assert tm1.chores.exists(NIGHTLY)
    assert NIGHTLY in tm1.chores.get_all_names()
    assert tm1.chores._get_tasks_count(NIGHTLY) == 2
    assert tm1.chores.delete(NIGHTLY).status_code == 204
    assert not tm1.chores.exists(NIGHTLY)
    assert NIGHTLY not in tm1.chores.get_all_names()
    with pytest.raises(TM1pyRestException) as gone:
        tm1.chores.delete(NIGHTLY)
    assert gone.value.status_code == 404


def test_what_was_created_is_what_is_stored(tm1):
    tm1.chores.create(nightly())
    chore = stored(tm1, NIGHTLY)
    assert chore["Name"] == NIGHTLY
    assert chore["StartTime"] == "2031-03-14T06:30:15Z"
    assert chore["DSTSensitive"] is False
    assert chore["Active"] is False
    assert chore["ExecutionMode"] == "MultipleCommit"
    # (TM1py sent P01DT02H03M04S and reads either form.)
    assert ChoreFrequency.from_string(chore["Frequency"]).frequency_string == "P01DT02H03M04S"
    assert [(task["Step"], task["Process"]["Name"]) for task in chore["Tasks"]] == [
        (0, "Snarfle Fill"),
        (1, "Snarfle Bump"),
    ]
    assert sorted(chore["Tasks"][0]["Parameters"], key=lambda p: p["Name"]) == [
        {"Name": "pS", "Value": "Wibble Text"},
        {"Name": "pV", "Value": 30},
    ]
    assert chore["Tasks"][1]["Parameters"] == [{"Name": "pBy", "Value": 1.5}]


@pytest.mark.xfail(
    strict=True,
    reason="the parameters of a task come back in the order of their names (pS, pV), not as sent and as the "
    "process has them (pV, pS): TM1py compares the lists and takes the task for changed",
)
def test_the_parameters_of_a_task_keep_their_order(tm1):
    tm1.chores.create(nightly())
    assert stored(tm1, NIGHTLY)["Tasks"][0]["Parameters"] == [
        {"Name": "pV", "Value": 30},
        {"Name": "pS", "Value": "Wibble Text"},
    ]


def test_a_chore_runs_its_tasks_in_order_with_their_parameters(tm1):
    tm1.chores.create(nightly())
    assert tm1.chores.execute_chore(NIGHTLY).status_code == 204
    # Fill: 30 + len('Wibble Text') = 41. Bump: 41 + 1.5.
    assert amounts(tm1) == (41, 42.5)


def test_a_task_without_parameters_runs_with_the_defaults_of_its_process(tm1):
    chore = nightly()
    chore.name = "Snarfle Defaults"
    chore.tasks = [ChoreTask(0, "Snarfle Bump", [{"Name": "pBy", "Value": 7}]), ChoreTask(1, "Snarfle Fill", [])]
    tm1.chores.create(chore)
    tm1.chores.execute_chore("Snarfle Defaults")
    # Bump first, on an empty Slot A: 0 + 7. Then Fill with its defaults: 2 + len('dflt').
    assert amounts(tm1) == (6, 7)


def test_a_chore_is_activated_and_deactivated(tm1):
    tm1.chores.create(nightly())
    assert stored(tm1, NIGHTLY)["Active"] is False
    assert tm1.chores.activate(NIGHTLY).status_code == 204
    assert stored(tm1, NIGHTLY)["Active"] is True
    assert tm1.chores.deactivate(NIGHTLY).status_code == 204
    assert stored(tm1, NIGHTLY)["Active"] is False
    # (Its first run is in 2031: activating it runs nothing.)
    assert amounts(tm1) == (None, None)


def test_a_chore_created_as_active_is_active(tm1):
    tm1.chores.create(nightly(active=True))
    assert stored(tm1, NIGHTLY)["Active"] is True
    tm1.chores.deactivate(NIGHTLY)


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=TASKS_EXPAND)
def test_a_chore_is_read_back(tm1):
    tm1.chores.create(nightly())
    chore = tm1.chores.get(NIGHTLY)
    assert chore.name == NIGHTLY
    assert chore.start_time.start_time_string == "2031-03-14T06:30:15Z"
    assert chore.dst_sensitivity is False
    assert chore.active is False
    assert chore.execution_mode == "MultipleCommit"
    assert chore.frequency.frequency_string == "P01DT02H03M04S"
    assert [(task.step, task.process_name) for task in chore.tasks] == [(0, "Snarfle Fill"), (1, "Snarfle Bump")]
    assert chore.tasks[1].parameters == [{"Name": "pBy", "Value": 1.5}]
    assert chore.execution_path == {NIGHTLY: ["Snarfle Fill", "Snarfle Bump"]}


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=TASKS_EXPAND)
def test_all_chores_are_read(tm1):
    tm1.chores.create(nightly())
    other = nightly()
    other.name = "Snarfle Weekly"
    other.frequency = ChoreFrequency(7, 0, 0, 0)
    tm1.chores.create(other)
    chores = {chore.name: chore for chore in tm1.chores.get_all() if chore.name.startswith("Snarfle")}
    assert sorted(chores) == [NIGHTLY, "Snarfle Weekly"]
    assert chores["Snarfle Weekly"].frequency.frequency_string == "P07DT00H00M00S"


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=TASKS_EXPAND)
def test_a_chore_is_changed(tm1):
    tm1.chores.create(nightly())
    chore = tm1.chores.get(NIGHTLY)
    chore.start_time = ChoreStartTime(2032, 1, 2, 3, 4, 5)
    chore.frequency = ChoreFrequency(0, 12, 0, 0)
    chore.execution_mode = Chore.SINGLE_COMMIT
    # The first task changed, the second replaced, a third added.
    chore.tasks = [
        ChoreTask(0, "Snarfle Fill", [{"Name": "pV", "Value": 9}, {"Name": "pS", "Value": "z"}]),
        ChoreTask(1, "Snarfle Fill", [{"Name": "pV", "Value": 100}, {"Name": "pS", "Value": ""}]),
        ChoreTask(2, "Snarfle Bump", [{"Name": "pBy", "Value": 3}]),
    ]
    tm1.chores.update(chore)
    read = tm1.chores.get(NIGHTLY)
    assert read.start_time.start_time_string == "2032-01-02T03:04:05Z"
    assert read.frequency.frequency_string == "P00DT12H00M00S"
    assert read.execution_mode == "SingleCommit"
    assert [task.process_name for task in read.tasks] == ["Snarfle Fill", "Snarfle Fill", "Snarfle Bump"]
    tm1.chores.execute_chore(NIGHTLY)
    assert amounts(tm1) == (100, 103)
    # Fewer tasks: the others are taken away.
    read.tasks = [ChoreTask(0, "Snarfle Bump", [{"Name": "pBy", "Value": 4}])]
    tm1.chores.update(read)
    assert [task.process_name for task in tm1.chores.get(NIGHTLY).tasks] == ["Snarfle Bump"]
    assert tm1.chores._get_tasks_count(NIGHTLY) == 1


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=TASKS_EXPAND)
def test_update_or_create_does_either(tm1):
    chore = nightly()
    tm1.chores.update_or_create(chore)
    assert tm1.chores.exists(NIGHTLY)
    chore.execution_mode = Chore.SINGLE_COMMIT
    tm1.chores.update_or_create(chore)
    assert stored(tm1, NIGHTLY)["ExecutionMode"] == "SingleCommit"


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=TASKS_EXPAND)
def test_the_start_time_is_set_in_the_time_of_the_server(tm1):
    tm1.chores.create(nightly(active=True))
    tm1.chores.set_local_start_time(NIGHTLY, datetime.datetime(2033, 5, 6, 7, 8, 9))
    chore = stored(tm1, NIGHTLY)
    # (The stored time is the server's 07:08:09 as UTC: the date at least is known here.)
    assert chore["StartTime"][:8] == "2033-05-"
    # It was active, so it is again.
    assert chore["Active"] is True
    tm1.chores.deactivate(NIGHTLY)


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=TASKS_EXPAND)
def test_a_chore_that_follows_daylight_saving_is_created(tm1):
    chore = nightly()
    chore.dst_sensitivity = True
    tm1.chores.create(chore)
    assert stored(tm1, NIGHTLY)["DSTSensitive"] is True


@pytest.mark.xfail(
    strict=True,
    raises=TM1pyRestException,
    reason="the $filter function replace() is refused (400 'Function replace unknown or currently not supported!')",
)
def test_the_chores_that_run_a_process_are_found(tm1):
    tm1.chores.create(nightly())
    assert [chore.name for chore in tm1.chores.search_for_process_name("Snarfle Bump")] == [NIGHTLY]
    assert tm1.chores.search_for_process_name("Snarfle No Such") == []


@pytest.mark.xfail(
    strict=True,
    raises=TM1pyRestException,
    reason="the $filter function isof() is refused (400 'Function isof unknown or currently not supported!')",
)
def test_the_chores_that_pass_a_value_are_found(tm1):
    tm1.chores.create(nightly())
    assert [chore.name for chore in tm1.chores.search_for_parameter_value("wibble")] == [NIGHTLY]
    assert tm1.chores.search_for_parameter_value("snarfle no such value") == []
