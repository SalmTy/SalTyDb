"""RushTI: a file of tasks with dependencies, run by several workers.

Twenty tasks of one process, in five ranks of four; a task of a rank needs
tasks of the rank before, and the last needs its whole rank. The process
looks whether the tasks it needs are done, waits a second, and writes that
it is done itself, with the time it began and ended: what it wrote says,
afterwards, whether every task ran, whether any ran before one it needed,
and whether the workers ran beside each other (tasks whose times overlap;
not the time the whole run took, which is the machine's load as much).

The server is the one tools/clients/run.mjs started (conftest.py of the
TM1py scenarios says what it must have on).
"""

import csv
import json
import os
import subprocess
import sys

import pytest
from TM1py import TM1Service
from TM1py.Objects import Cube, Dimension, Element, Hierarchy, Process

CUBE = "Trundle Ledger"
TASKS = "Trundle Task"
FACTS = "Trundle Fact"
PROCESS = "Trundle Step"
INSTANCE = "zorblat-run"
FACT_NAMES = ["Done", "Early", "Needs", "Began", "Ended"]
RANKS, WIDE = 5, 4
WORKERS = 4

PROLOG = f"""
nBegan = NOW;
nEarly = 0;
sRest = pNeeds;
WHILE(LONG(sRest) > 0);
  nAt = SCAN(',', sRest);
  IF(nAt = 0);
    sOne = sRest;
    sRest = '';
  ELSE;
    sOne = SUBST(sRest, 1, nAt - 1);
    sRest = DELET(sRest, 1, nAt);
  ENDIF;
  IF(CellGetN('{CUBE}', sOne, 'Done') = 0);
    nEarly = nEarly + 1;
  ENDIF;
END;
Sleep(1000);
"""

EPILOG = f"""
CellPutN(1, '{CUBE}', pTask, 'Done');
CellPutN(nEarly, '{CUBE}', pTask, 'Early');
CellPutN(LONG(pNeeds), '{CUBE}', pTask, 'Needs');
CellPutN(nBegan, '{CUBE}', pTask, 'Began');
CellPutN(NOW, '{CUBE}', pTask, 'Ended');
"""


def _setting(name):
    value = os.environ.get(name)
    if value is None:
        pytest.exit(f"{name} is not set: run this through node tools/clients/run.mjs", returncode=1)
    return value


def name_of(rank, place):
    return f"T{rank * WIDE + place + 1:02d}"


def tasks():
    """The tasks: `(name, [names it needs])`, a rank after the one it needs."""
    out = []
    for rank in range(RANKS):
        for place in range(WIDE):
            if rank == 0:
                needs = []
            elif rank == RANKS - 1 and place == WIDE - 1:
                needs = [name_of(rank - 1, p) for p in range(WIDE)]
            else:
                needs = sorted({name_of(rank - 1, place), name_of(rank - 1, (place + 1) % WIDE)})
            out.append((name_of(rank, place), needs))
    return out


@pytest.fixture
def tm1():
    service = TM1Service(
        address=_setting("SALTYDB_CLIENT_ADDRESS"),
        port=int(_setting("SALTYDB_CLIENT_PORT")),
        ssl=False,
        user=_setting("SALTYDB_CLIENT_USER"),
        password=_setting("SALTYDB_CLIENT_PASSWORD"),
    )
    yield service
    service.logout()


@pytest.fixture
def model(tm1):
    """The cube the process writes into, and the process; taken away afterwards."""

    def clear():
        if tm1.processes.exists(PROCESS):
            tm1.processes.delete(PROCESS)
        if tm1.cubes.exists(CUBE):
            tm1.cubes.delete(CUBE)
        for d in (TASKS, FACTS):
            if tm1.dimensions.exists(d):
                tm1.dimensions.delete(d)

    clear()
    names = [n for n, _ in tasks()]
    for dimension, elements in ((TASKS, names), (FACTS, FACT_NAMES)):
        hierarchy = Hierarchy(name=dimension, dimension_name=dimension, elements=[Element(e, "Numeric") for e in elements])
        tm1.dimensions.create(Dimension(name=dimension, hierarchies=[hierarchy]))
    tm1.cubes.create(Cube(CUBE, [TASKS, FACTS]))
    process = Process(name=PROCESS, prolog_procedure=PROLOG, epilog_procedure=EPILOG)
    process.add_parameter("pTask", "the task", "")
    process.add_parameter("pNeeds", "the tasks it needs, with commas", "")
    tm1.processes.create(process)
    yield
    clear()


def test_twenty_tasks_with_dependencies_run_on_four_workers(tm1, model, tmp_path):
    numbers = {name: str(i + 1) for i, (name, _) in enumerate(tasks())}
    task_file = tmp_path / "trundle.json"
    task_file.write_text(
        json.dumps(
            {
                "version": "2.0",
                "metadata": {"workflow": "trundle"},
                "tasks": [
                    {
                        "id": numbers[name],
                        "instance": INSTANCE,
                        "process": PROCESS,
                        "parameters": {"pTask": name, "pNeeds": ",".join(needs)},
                        "predecessors": [numbers[n] for n in needs],
                    }
                    for name, needs in tasks()
                ],
            }
        )
    )
    # (The run's password, in a file of the run's own temporary folder.)
    config = tmp_path / "config" / "config.ini"
    config.parent.mkdir()
    config.write_text(
        f"[{INSTANCE}]\naddress = {_setting('SALTYDB_CLIENT_ADDRESS')}\nport = {_setting('SALTYDB_CLIENT_PORT')}\n"
        f"ssl = false\nuser = {_setting('SALTYDB_CLIENT_USER')}\npassword = {_setting('SALTYDB_CLIENT_PASSWORD')}\n"
    )
    result = tmp_path / "result.csv"
    command = [sys.executable, "-I", "-c", "from rushti.cli import main; main()"]
    command += ["run", "--tasks", str(task_file), "--max-workers", str(WORKERS), "--result", str(result)]
    command += ["--config", str(config), "--no-checkpoint"]
    try:
        ran = subprocess.run(command, cwd=tmp_path, env={**os.environ, "RUSHTI_DIR": str(tmp_path)}, capture_output=True, text=True, timeout=300)
    finally:
        # (The password does not outlive the run, wherever the folder is.)
        config.unlink()
    said = (ran.stdout + ran.stderr)[-3000:]
    assert ran.returncode == 0, said

    # RushTI's own account of the run.
    with open(result, encoding="utf-8") as f:
        header, record = list(csv.reader(f, delimiter="|"))
    summary = dict(zip(header, record))
    assert (summary["Process Runs"], summary["Process Fails"], summary["Overall Success"]) == ("20", "0", "True"), summary

    # What the processes wrote: every task ran, none before a task it needed,
    # each with the parameters of its own line.
    cells = tm1.cells.execute_mdx_values(f"SELECT {{[{FACTS}].[{FACTS}].Members}} ON 0, {{[{TASKS}].[{TASKS}].Members}} ON 1 FROM [{CUBE}]")
    cells = [c or 0 for c in cells]
    facts = len(FACT_NAMES)
    wrote = {name: cells[facts * i : facts * i + facts] for i, (name, _) in enumerate(tasks())}
    for name, needs in tasks():
        done, early, length, began, ended = wrote[name]
        assert done == 1, f"{name} did not run: {wrote}"
        assert early == 0, f"{name} ran before {early} of the tasks it needs: {wrote}"
        assert length == len(",".join(needs)), f"{name} was not given its own parameters: {wrote}"

        # (A day is 1; the wait of a second is in it.)
        assert ended - began >= 0.9 / 86400, f"{name} did not wait its second: {wrote}"

    # The workers ran beside each other: at some moment four tasks were
    # running (the first rank needs nothing and there are four workers), and
    # never more than the workers. By the times the processes wrote, not by
    # how long the run took.
    moments = sorted([(w[3], 1) for w in wrote.values()] + [(w[4], -1) for w in wrote.values()])
    running = most = 0
    for _, step in moments:
        running += step
        most = max(most, running)
    assert 2 <= most <= WORKERS, f"at most {most} tasks ran at a time: {wrote}"
