"""Processes: create, read, update, compile, run with parameters, the outcome
of a run, the error log, code run without a stored process, debugging.

The model (made here, removed at the end): the cube Grobbit Store over
Grobbit Item (Gro A, Gro B) and Grobbit Gauge (Amount, a number; Label, a
text). Every process is named Grobbit ... and is deleted by the scenario
that made it.

(TM1py puts the two "Generated Statements" lines in front of every
procedure, so the first line a scenario writes is line 3.)
"""

import json

import pytest
from TM1py.Exceptions import TM1pyRestException
from TM1py.Objects import Cube, Dimension, Element, Hierarchy, Process, ProcessDebugBreakpoint

from conftest import connect

ITEM, GAUGE, CUBE = "Grobbit Item", "Grobbit Gauge", "Grobbit Store"

WITH_RETURN = (
    "tm1.ExecuteWithReturn?$expand=* and ExecuteProcessWithReturn?$expand=* are answered without "
    "ErrorLogFile (it is there with $expand=ErrorLogFile): TM1py reads it and raises KeyError"
)
REPLACE = "the $filter function replace() is refused (400 'Function replace unknown or currently not supported!')"


@pytest.fixture(scope="module")
def store(server):
    tm1 = connect(server)

    def remove():
        for name in tm1.processes.get_all_names():
            if name.startswith("Grobbit") or name.startswith("}Grobbit"):
                tm1.processes.delete(name)
        if tm1.cubes.exists(CUBE):
            tm1.cubes.delete(CUBE)
        for dimension in (ITEM, GAUGE):
            if tm1.dimensions.exists(dimension):
                tm1.dimensions.delete(dimension)

    remove()
    try:
        tm1.dimensions.create(
            Dimension(ITEM, [Hierarchy(ITEM, ITEM, [Element("Gro A", "Numeric"), Element("Gro B", "Numeric")])])
        )
        tm1.dimensions.create(
            Dimension(GAUGE, [Hierarchy(GAUGE, GAUGE, [Element("Amount", "Numeric"), Element("Label", "String")])])
        )
        tm1.cubes.create(Cube(CUBE, [ITEM, GAUGE]))
        yield tm1
    finally:
        try:
            remove()
        finally:
            tm1.logout()


@pytest.fixture
def tm1(store):
    """The signed-in client; the cube is empty and no Grobbit process is left when the scenario is done."""
    yield store
    for name in store.processes.get_all_names():
        if name.startswith("Grobbit") or name.startswith("}Grobbit"):
            store.processes.delete(name)
    store.processes.execute_ti_code([f"CubeClearData('{CUBE}');"])


def cell(tm1, item, gauge="Amount"):
    return tm1.cells.get_value(CUBE, f"{item},{gauge}")


def loader():
    """Writes pCount * 2 + the length of pLabel to Gro A, and pLabel with a '!' to its label."""
    process = Process(
        name="Grobbit Load",
        prolog_procedure=f"nTotal = pCount * 2 + LONG(pLabel);\r\nCellPutN(nTotal, '{CUBE}', 'Gro A', 'Amount');",
        epilog_procedure=f"CellPutS(pLabel | '!', '{CUBE}', 'Gro A', 'Label');",
    )
    process.add_parameter("pCount", "How many", 5)
    process.add_parameter("pLabel", "Which label", "abc")
    process.add_variable("vOne", "String")
    process.add_variable("vTwo", "Numeric")
    return process


def test_a_process_is_created_and_read_back(tm1):
    sent = loader()
    assert not tm1.processes.exists("Grobbit Load")
    tm1.processes.create(sent)
    assert tm1.processes.exists("Grobbit Load")

    read = tm1.processes.get("Grobbit Load")
    assert read.name == "Grobbit Load"
    assert read.prolog_procedure == sent.prolog_procedure
    assert read.prolog_procedure.endswith(
        "#****End: Generated Statements****\r\n"
        "nTotal = pCount * 2 + LONG(pLabel);\r\nCellPutN(nTotal, 'Grobbit Store', 'Gro A', 'Amount');"
    )
    assert read.metadata_procedure == sent.metadata_procedure
    assert read.data_procedure == sent.data_procedure
    assert read.epilog_procedure == sent.epilog_procedure
    assert read.parameters == [
        {"Name": "pCount", "Prompt": "How many", "Value": 5, "Type": "Numeric"},
        {"Name": "pLabel", "Prompt": "Which label", "Value": "abc", "Type": "String"},
    ]
    assert [(v["Name"], v["Type"], v["Position"]) for v in read.variables] == [
        ("vOne", "String", 1),
        ("vTwo", "Numeric", 2),
    ]
    assert read.datasource_type == "None"
    assert read.has_security_access is False


@pytest.mark.xfail(
    strict=True,
    reason="UIData and VariablesUIData, what an editor keeps with a process, are not stored: they come back empty",
)
def test_a_process_comes_back_as_it_was_sent(tm1):
    sent = loader()
    tm1.processes.create(sent)
    assert json.loads(tm1.processes.get("Grobbit Load").body) == json.loads(sent.body)


def test_the_processes_are_listed_with_and_without_the_hidden_ones(tm1):
    tm1.processes.create(loader())
    tm1.processes.create(Process(name="}Grobbit Hidden", prolog_procedure="nX = 1;"))
    everything = tm1.processes.get_all_names()
    assert "Grobbit Load" in everything and "}Grobbit Hidden" in everything
    shown = tm1.processes.get_all_names(skip_control_processes=True)
    assert "Grobbit Load" in shown and "}Grobbit Hidden" not in shown
    whole = {process.name: process for process in tm1.processes.get_all()}
    assert whole["Grobbit Load"].parameters[0]["Name"] == "pCount"
    assert "}Grobbit Hidden" in whole
    assert "}Grobbit Hidden" not in [process.name for process in tm1.processes.get_all(skip_control_processes=True)]


def test_a_process_is_found_by_its_name(tm1):
    tm1.processes.create(loader())
    tm1.processes.create(Process(name="Grobbit Other", prolog_procedure="nX = 1;"))
    assert tm1.processes.search_string_in_name(name_startswith="grobbit l") == ["Grobbit Load"]
    assert tm1.processes.search_string_in_name(name_contains="BIT LO") == ["Grobbit Load"]
    assert tm1.processes.search_string_in_name(name_contains=["grobbit", "oth"]) == ["Grobbit Other"]
    assert tm1.processes.search_string_in_name(name_contains=["bit lo", "bit ot"], name_contains_operator="or") == [
        "Grobbit Load",
        "Grobbit Other",
    ]


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=REPLACE)
def test_a_process_is_found_by_its_code(tm1):
    tm1.processes.create(loader())
    tm1.processes.create(Process(name="Grobbit Other", prolog_procedure="nX = 1;"))
    assert tm1.processes.search_string_in_code("CellPutS( pLabel") == ["Grobbit Load"]
    assert tm1.processes.search_string_in_code("no such grobbit text") == []


def test_a_process_is_updated(tm1):
    tm1.processes.create(loader())
    process = tm1.processes.get("Grobbit Load")
    process.prolog_procedure = f"CellPutN(pCount * 3, '{CUBE}', 'Gro B', 'Amount');"
    process.epilog_procedure = ""
    process.remove_parameter("pLabel")
    process.add_parameter("pExtra", "One more", 1.5)
    tm1.processes.update(process)

    read = tm1.processes.get("Grobbit Load")
    assert read.prolog_procedure.endswith("\r\nCellPutN(pCount * 3, 'Grobbit Store', 'Gro B', 'Amount');")
    assert [(p["Name"], p["Value"], p["Type"]) for p in read.parameters] == [
        ("pCount", 5, "Numeric"),
        ("pExtra", 1.5, "Numeric"),
    ]
    assert [v["Name"] for v in read.variables] == ["vOne", "vTwo"]
    tm1.processes.execute("Grobbit Load", pCount=4)
    assert cell(tm1, "Gro B") == 12
    assert cell(tm1, "Gro A") is None


@pytest.mark.xfail(
    strict=True,
    raises=IndexError,
    reason="VariablesUIData is not stored, so a process read from the server has none, and TM1py's "
    "Process.remove_variable, which takes the variable's entry out of it, raises IndexError",
)
def test_a_variable_is_taken_out_of_a_process_read_from_the_server(tm1):
    tm1.processes.create(loader())
    process = tm1.processes.get("Grobbit Load")
    process.remove_variable("vTwo")
    tm1.processes.update(process)
    assert [v["Name"] for v in tm1.processes.get("Grobbit Load").variables] == ["vOne"]


def test_update_or_create_does_either(tm1):
    process = Process(name="Grobbit Either", prolog_procedure=f"CellPutN(1, '{CUBE}', 'Gro A', 'Amount');")
    tm1.processes.update_or_create(process)
    assert tm1.processes.exists("Grobbit Either")
    process.prolog_procedure = f"CellPutN(2, '{CUBE}', 'Gro A', 'Amount');"
    tm1.processes.update_or_create(process)
    tm1.processes.execute("Grobbit Either")
    assert cell(tm1, "Gro A") == 2


def test_a_process_is_deleted(tm1):
    tm1.processes.create(loader())
    tm1.processes.delete("Grobbit Load")
    assert not tm1.processes.exists("Grobbit Load")
    assert "Grobbit Load" not in tm1.processes.get_all_names()
    for call in (tm1.processes.delete, tm1.processes.get, tm1.processes.execute, tm1.processes.compile):
        with pytest.raises(TM1pyRestException) as refused:
            call("Grobbit Load")
        assert refused.value.status_code == 404


def test_a_stored_process_is_compiled(tm1):
    tm1.processes.create(loader())
    assert tm1.processes.compile("Grobbit Load") == []
    tm1.processes.create(
        Process(name="Grobbit Broken", prolog_procedure="nX = 1;\r\nnY = ;", epilog_procedure="nZ = 2;\r\nnW = (3;")
    )
    errors = tm1.processes.compile("Grobbit Broken")
    assert [(e["Procedure"], e["LineNumber"]) for e in errors] == [("Prolog", 4)]
    assert isinstance(errors[0]["Message"], str) and errors[0]["Message"]


def test_code_is_compiled_without_storing_it(tm1):
    assert tm1.processes.compile_process(loader()) == []
    errors = tm1.processes.compile_process(Process(name="Grobbit Unsaved", epilog_procedure="nZ = 2;\r\n\r\nnW = (3;"))
    assert [(e["Procedure"], e["LineNumber"]) for e in errors] == [("Epilog", 5)]
    assert not tm1.processes.exists("Grobbit Unsaved")


def test_a_process_is_run_with_its_defaults_and_with_parameters(tm1):
    tm1.processes.create(loader())
    # The defaults: 5 * 2 + len('abc').
    assert tm1.processes.execute("Grobbit Load").status_code == 204
    assert (cell(tm1, "Gro A"), cell(tm1, "Gro A", "Label")) == (13, "abc!")
    # Both given, as keywords: 7 * 2 + len('hello').
    tm1.processes.execute("Grobbit Load", pCount=7, pLabel="hello")
    assert (cell(tm1, "Gro A"), cell(tm1, "Gro A", "Label")) == (19, "hello!")
    # One given, in the older form: 1.25 * 2 + len('abc').
    tm1.processes.execute("Grobbit Load", parameters={"Parameters": [{"Name": "pCount", "Value": 1.25}]})
    assert (cell(tm1, "Gro A"), cell(tm1, "Gro A", "Label")) == (5.5, "abc!")


def test_a_process_runs_another_and_reads_what_it_wrote(tm1):
    tm1.processes.create(loader())
    tm1.processes.create(
        Process(
            name="Grobbit Parent",
            prolog_procedure=(
                "nRet = ExecuteProcess('Grobbit Load', 'pCount', 20, 'pLabel', 'xy');\r\n"
                "IF(nRet = ProcessExitNormal);\r\n"
                f"  CellPutN(CellGetN('{CUBE}', 'Gro A', 'Amount') + 100, '{CUBE}', 'Gro B', 'Amount');\r\n"
                "ENDIF;"
            ),
        )
    )
    tm1.processes.execute("Grobbit Parent")
    # 20 * 2 + len('xy') = 42, and 100 more beside it.
    assert (cell(tm1, "Gro A"), cell(tm1, "Gro B"), cell(tm1, "Gro A", "Label")) == (42, 142, "xy!")


def test_lines_of_code_are_run_without_a_stored_process(tm1):
    before = tm1.processes.get_all_names()
    answer = tm1.processes.execute_ti_code(
        [f"nA = 6;", f"CellPutN(nA * 7, '{CUBE}', 'Gro A', 'Amount');"],
        [f"CellPutN(CellGetN('{CUBE}', 'Gro A', 'Amount') / 4, '{CUBE}', 'Gro B', 'Amount');"],
    )
    assert answer.status_code == 204
    assert (cell(tm1, "Gro A"), cell(tm1, "Gro B")) == (42, 10.5)
    # (TM1py stores the lines as a process of its own and deletes it again.)
    assert tm1.processes.get_all_names() == before


def test_lines_of_code_that_fail_are_refused_and_leave_nothing_behind(tm1):
    before = tm1.processes.get_all_names()
    with pytest.raises(TM1pyRestException) as refused:
        tm1.processes.execute_ti_code(["ProcessError;"])
    assert refused.value.status_code >= 400
    with pytest.raises(TM1pyRestException):
        tm1.processes.execute_ti_code(["nX = ;"])
    assert tm1.processes.get_all_names() == before


def test_how_a_run_ended_shows_in_the_answer_of_a_plain_run(tm1):
    tm1.processes.create(
        Process(name="Grobbit Quit", prolog_procedure=f"CellPutN(2, '{CUBE}', 'Gro B', 'Amount');\r\nProcessQuit;")
    )
    tm1.processes.create(
        Process(
            name="Grobbit Minor",
            prolog_procedure=(
                f"CellPutN(1, '{CUBE}', 'Gro Zed', 'Amount');\r\nCellPutN(3, '{CUBE}', 'Gro A', 'Amount');"
            ),
        )
    )
    tm1.processes.create(Process(name="Grobbit Abort", prolog_procedure="ProcessError;"))
    # A run that quits, and one with a line that fails and is skipped, are no error to TM1py.
    assert tm1.processes.execute("Grobbit Quit").status_code == 204
    assert cell(tm1, "Gro B") == 2
    assert tm1.processes.execute("Grobbit Minor").status_code == 204
    assert cell(tm1, "Gro A") == 3
    # A run that is aborted is one.
    with pytest.raises(TM1pyRestException) as aborted:
        tm1.processes.execute("Grobbit Abort")
    assert aborted.value.status_code >= 400


def test_the_error_log_of_a_run_is_listed_and_read(tm1):
    tm1.processes.create(
        Process(name="Grobbit Minor", prolog_procedure=f"nX = 1;\r\nCellPutN(1, '{CUBE}', 'Gro Zed', 'Amount');")
    )
    tm1.processes.create(Process(name="Grobbit Clean", prolog_procedure="nX = 1;"))
    before = tm1.processes.get_error_log_filenames("Grobbit Minor")
    logged = len(tm1.processes.get_processerrorlogs("Grobbit Minor"))
    tm1.processes.execute("Grobbit Minor")
    tm1.processes.execute("Grobbit Clean")

    files = tm1.processes.get_error_log_filenames("Grobbit Minor")
    assert len(files) == len(before) + 1
    newest = files[-1]
    assert newest not in before and "Grobbit Minor" in newest and newest.endswith(".log")
    assert tm1.processes.get_error_log_file_content(newest).lstrip("﻿") == (
        'Error: Prolog procedure line (4): Invalid key: Dimension Name: "Grobbit Item", '
        'Element Name (Key): "Gro Zed"\r\n'
    )
    # A run without an error leaves no file.
    assert tm1.processes.get_error_log_filenames("Grobbit Clean") == []
    # The newest first, one only.
    assert tm1.processes.get_error_log_filenames("Grobbit Minor", top=1, descending=True) == [newest]
    assert newest in tm1.processes.get_error_log_filenames()
    assert newest in tm1.processes.search_error_log_filenames("grobbit MINOR")
    assert tm1.processes.search_error_log_filenames("grobbit no such") == []
    with pytest.raises(ValueError):
        tm1.processes.get_error_log_filenames("Grobbit Never Made")

    logs = tm1.processes.get_processerrorlogs("Grobbit Minor")
    assert len(logs) == logged + 1 and list(logs[-1]) == ["Timestamp"]
    assert tm1.processes.get_processerrorlogs("Grobbit Clean") == []


@pytest.mark.xfail(
    strict=True,
    raises=TM1pyRestException,
    reason="GET Processes('p')/ErrorLogs('timestamp')/Content is answered 405 'This resource does not take GET requests.'",
)
def test_the_last_message_of_a_process_is_read_from_its_error_logs(tm1):
    tm1.processes.create(Process(name="Grobbit Minor", prolog_procedure=f"CellPutN(1, '{CUBE}', 'Gro Zed', 'Amount');"))
    tm1.processes.execute("Grobbit Minor")
    assert tm1.processes.get_last_message_from_processerrorlog("Grobbit Minor").lstrip("﻿") == (
        'Error: Prolog procedure line (3): Invalid key: Dimension Name: "Grobbit Item", '
        'Element Name (Key): "Gro Zed"\r\n'
    )


# How a run ended, by the code that ran.
OUTCOMES = {
    "nX = 1;": (True, "CompletedSuccessfully", False),
    "ProcessBreak;": (True, "CompletedSuccessfully", False),
    "ProcessQuit;": (False, "QuitCalled", False),
    "ProcessError;": (False, "Aborted", True),
    "ItemReject('not this one');": (False, "CompletedWithMessages", True),
    f"CellPutN(1, '{CUBE}', 'Gro Zed', 'Amount');": (False, "HasMinorErrors", True),
}


@pytest.mark.xfail(strict=True, raises=KeyError, reason=WITH_RETURN)
def test_a_run_with_return_says_how_it_ended(tm1):
    for number, (code, (success, status, logged)) in enumerate(OUTCOMES.items()):
        name = f"Grobbit Outcome {number}"
        tm1.processes.create(Process(name=name, prolog_procedure=code))
        ended = tm1.processes.execute_with_return(name)
        assert ended[:2] == (success, status), code
        if logged:
            assert name in ended[2] and ended[2] in tm1.processes.get_error_log_filenames(name)
        else:
            assert ended[2] is None


@pytest.mark.xfail(strict=True, raises=KeyError, reason=WITH_RETURN)
def test_a_run_with_return_takes_parameters(tm1):
    tm1.processes.create(loader())
    assert tm1.processes.execute_with_return("Grobbit Load", pCount=10, pLabel="x") == (
        True,
        "CompletedSuccessfully",
        None,
    )
    assert (cell(tm1, "Gro A"), cell(tm1, "Gro A", "Label")) == (21, "x!")


@pytest.mark.xfail(strict=True, raises=KeyError, reason=WITH_RETURN)
def test_code_that_is_not_stored_is_run_with_return(tm1):
    process = Process(name="", prolog_procedure=f"CellPutN(pValue + 1, '{CUBE}', 'Gro B', 'Amount');")
    process.add_parameter("pValue", "A value", 1)
    assert tm1.processes.execute_process_with_return(process, pValue=41) == (True, "CompletedSuccessfully", None)
    assert cell(tm1, "Gro B") == 42
    for code, (success, status, logged) in OUTCOMES.items():
        ended = tm1.processes.execute_process_with_return(Process(name="", prolog_procedure=code))
        assert ended[:2] == (success, status), code
        assert (ended[2] is not None) == logged, code


@pytest.mark.xfail(strict=True, raises=KeyError, reason=WITH_RETURN)
def test_a_condition_is_evaluated_by_the_server(tm1):
    tm1.processes.execute_ti_code([f"CellPutN(8, '{CUBE}', 'Gro A', 'Amount');"])
    assert tm1.processes.evaluate_boolean_ti_expression(f"CellGetN('{CUBE}', 'Gro A', 'Amount') = 8") is True
    assert tm1.processes.evaluate_boolean_ti_expression(f"CellGetN('{CUBE}', 'Gro A', 'Amount') > 8;") is False


def test_how_a_run_ended_is_right_when_the_error_log_is_asked_for_by_its_name(tm1):
    # Not what TM1py sends ($expand=*, the four scenarios above): the same
    # requests with $expand=ErrorLogFile, read by TM1py's own code. This is
    # what the scenarios above will see once `*` takes the error log in.
    for number, (code, (success, status, logged)) in enumerate(OUTCOMES.items()):
        name = f"Grobbit Outcome {number}"
        tm1.processes.create(Process(name=name, prolog_procedure=code))
        url = f"/Processes('{name}')/tm1.ExecuteWithReturn?$expand=ErrorLogFile"
        ended = tm1.processes._execute_with_return_parse_response(tm1.connection.POST(url, "{}"))
        assert ended[:2] == (success, status), code
        if logged:
            assert name in ended[2] and ended[2] in tm1.processes.get_error_log_filenames(name)
        else:
            assert ended[2] is None
        unbound = json.dumps({"Process": json.loads(Process(name="", prolog_procedure=code).body)})
        answer = tm1.connection.POST("/ExecuteProcessWithReturn?$expand=ErrorLogFile", unbound)
        ended = tm1.processes._execute_with_return_parse_response(answer)
        assert ended[:2] == (success, status), code
        assert (ended[2] is not None) == logged, code


def stepper():
    return Process(name="Grobbit Steps", prolog_procedure="nA = 4;\r\nnB = nA * 5;\r\nsC = 'done';")


def finish(tm1, debug_id):
    """Lets a process that is being debugged run to its end (or it waits for its debugger)."""
    for _ in range(10):
        try:
            if tm1.processes.debug_continue(debug_id)["Status"] == "Complete":
                return
        except TM1pyRestException:
            return


def test_a_process_is_started_under_the_debugger_and_let_run(tm1):
    tm1.processes.create(stepper())
    started = tm1.processes.debug_process("Grobbit Steps")
    try:
        assert started["Status"] == "Paused"
        frame = started["CallStack"][0]
        assert (frame["Procedure"], frame["LineNumber"], frame["Process"]["Name"]) == ("Prolog", 3, "Grobbit Steps")
        assert started["Breakpoints"] == []
        debug_id = started["ID"]
        assert tm1.processes.debug_get_process_procedure(debug_id) == "Prolog"
        assert tm1.processes.debug_get_process_line_number(debug_id) == 3
        assert tm1.processes.debug_get_record_number(debug_id) == 0
        assert tm1.processes.debug_get_breakpoints(debug_id) == []
        # One line on: nA is set, nB is not yet.
        stepped = tm1.processes.debug_step_over(debug_id)
        assert stepped["CallStack"][0]["LineNumber"] == 4
        values = tm1.processes.debug_get_variable_values(debug_id)
        assert (values["nA"], values["nB"]) == (4, 0)
        ended = tm1.processes.debug_continue(debug_id)
        assert ended["Status"] == "Complete"
        assert ended["Result"]["ProcessExecuteStatusCode"] == "CompletedSuccessfully"
    finally:
        finish(tm1, started["ID"])


@pytest.mark.xfail(
    strict=True,
    raises=TM1pyRestException,
    reason="POST ProcessDebugContexts('id')/Breakpoints with a list of breakpoints, as TM1py sends them, is refused "
    "(400 'Only line and data breakpoints are supported.'); one breakpoint as an object is taken",
)
def test_a_process_is_run_to_a_breakpoint(tm1):
    tm1.processes.create(stepper())
    debug_id = tm1.processes.debug_process("Grobbit Steps")["ID"]
    try:
        tm1.processes.debug_add_breakpoint(
            debug_id,
            ProcessDebugBreakpoint(
                breakpoint_id=1,
                breakpoint_type="ProcessDebugContextLineBreakpoint",
                enabled=True,
                hit_mode="BreakAlways",
                process_name="Grobbit Steps",
                procedure="Prolog",
                line_number=5,
            ),
        )
        assert [b.line_number for b in tm1.processes.debug_get_breakpoints(debug_id)] == [5]
        assert tm1.processes.debug_continue(debug_id)["Status"] == "Paused"
        assert tm1.processes.debug_get_process_line_number(debug_id) == 5
        assert tm1.processes.debug_get_current_breakpoint(debug_id).breakpoint_id == 1
        values = tm1.processes.debug_get_variable_values(debug_id)
        assert (values["nA"], values["nB"], values["sC"]) == (4, 20, "")
        tm1.processes.debug_remove_breakpoint(debug_id, 1)
        assert tm1.processes.debug_get_breakpoints(debug_id) == []
        assert tm1.processes.debug_continue(debug_id)["Status"] == "Complete"
    finally:
        finish(tm1, debug_id)


@pytest.mark.xfail(
    strict=True,
    reason="$expand=CallStack($expand=Variables($filter=tolower(Name) eq 'nb';$select=Value)): the filter inside is "
    "not applied, the first variable of all is given ('NULL', the type of the data source)",
)
def test_one_variable_is_read_while_debugging(tm1):
    tm1.processes.create(stepper())
    debug_id = tm1.processes.debug_process("Grobbit Steps")["ID"]
    try:
        tm1.processes.debug_step_over(debug_id)
        tm1.processes.debug_step_over(debug_id)
        assert tm1.processes.debug_get_single_variable_value(debug_id, "nB") == 20
    finally:
        finish(tm1, debug_id)
