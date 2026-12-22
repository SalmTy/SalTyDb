"""What a client reads of the server: its name, version and configuration,
the message log, the transaction log, the audit log, the loggers.

A scenario that needs something in a log puts it there itself, with a mark
of its own (Zimwick and a number made for the run) so that it finds its
entries among those of every other scenario. The model of the transaction
log scenarios (made here, removed at the end): the cube Zimwick Pad over
Zimwick Row (Zim A, Zim B) and Zimwick Gauge (Count).
"""

import datetime
import json
import uuid

import pytest
from TM1py.Exceptions import TM1pyRestException
from TM1py.Objects import Cube, Dimension, Element, Hierarchy, Process

pytestmark = pytest.mark.filterwarnings("ignore:Server Service will be moved")

ROW, GAUGE, CUBE = "Zimwick Row", "Zimwick Gauge", "Zimwick Pad"

WITH_RETURN = (
    "ExecuteProcessWithReturn?$expand=* is answered without ErrorLogFile (it is there with $expand=ErrorLogFile): "
    "TM1py reads it and raises KeyError"
)
DATE_LITERAL = (
    "a date and time in $filter, as TM1py writes it (TimeStamp ge 2026-12-22T08:00:00Z), is refused "
    "(400 'Syntax error at position 17 in $filter: Expecting end of input.')"
)
SPACED_CODE = (
    "TM1py hands the one statement over as a text where a list of lines is taken, so it arrives with a line "
    "break after every letter; the server reads the first letter as a function name (400 ProcessAborted). "
    "TM1py ships this call and its own tests run it against TM1, whose compiler must take no notice of "
    "white space inside a name (not checked against TM1 in this work)"
)


@pytest.fixture
def mark():
    """A text no other entry of the log has."""
    return f"Zimwick {uuid.uuid4().int % 10**12:012d}"


def log(tm1, *entries):
    """Writes entries to the message log with a process: (level, text) each."""
    tm1.processes.execute_ti_code([f"LogOutput('{level}', '{text}');" for level, text in entries])


# --- The server itself -------------------------------------------------------


def test_the_server_tells_its_name_and_version(tm1, server):
    assert tm1.server.get_server_name() == server["database"]
    assert tm1.server.get_product_version() == tm1.version
    configuration = tm1.server.get_configuration()
    assert configuration["ServerName"] == server["database"]
    assert configuration["ProductVersion"] == tm1.version
    assert configuration["HTTPPortNumber"] == server["port"]
    assert configuration["UsingSSL"] is False
    assert configuration["SecurityMode"] == "Basic"
    assert tm1.configuration.get_all() == configuration
    # (TM1py drops the @odata.context of an answer.)
    assert not [key for key in configuration if key.startswith("@")]


def test_the_configuration_is_read(tm1, server):
    static = tm1.server.get_static_configuration()
    active = tm1.server.get_active_configuration()
    assert static["Server"]["Port"] == server["port"]
    # The setting these clients need, as the file has it and as it is in force.
    assert static["Server"]["ReferenceClients"] is True
    assert active["Server"]["ReferenceClients"] is True
    # What TM1py and other clients ask of the configuration in force.
    assert active["Administration"]["DisableSandboxing"] is False
    assert active["Modelling"]["EnableNewHierarchyCreation"] is True
    assert tm1.server.get_performance_monitor_state() is False
    assert tm1.configuration.get_static() == static


@pytest.mark.xfail(
    strict=True,
    raises=TM1pyRestException,
    reason="GET Configuration/AdminHost/$value and Configuration/DataBaseDirectory/$value are answered 404 "
    "(\"'AdminHost' is not a setting of Configuration.\")",
)
def test_the_admin_host_and_the_data_folder_are_told(tm1):
    assert isinstance(tm1.server.get_admin_host(), str)
    assert tm1.server.get_data_directory() != ""


@pytest.mark.xfail(
    strict=True,
    raises=json.JSONDecodeError,
    reason="GET $metadata is answered as XML whatever is asked for; TM1py asks with Accept: application/json and "
    "reads the answer as JSON",
)
def test_the_description_of_the_api_is_read(tm1):
    metadata = tm1.server.get_api_metadata()
    assert isinstance(metadata, dict) and metadata


def test_the_data_is_saved_by_a_line_of_code(tm1):
    assert tm1.processes.execute_ti_code(["SaveDataAll;"]).status_code == 204


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=SPACED_CODE)
def test_the_data_is_saved_by_tm1pys_own_call(tm1):
    assert tm1.server.save_data().status_code == 204


# --- The message log ---------------------------------------------------------


def test_the_message_log_is_read_newest_first_or_oldest_first(tm1, mark):
    log(tm1, ("INFO", f"{mark} first"), ("INFO", f"{mark} second"), ("INFO", f"{mark} third"))
    newest_first = tm1.message_logs.get_entries(msg_contains=mark)
    assert [entry["Message"].split(" process=")[0] for entry in newest_first] == [
        f"{mark} third",
        f"{mark} second",
        f"{mark} first",
    ]
    assert sorted(newest_first[0]) == ["ID", "Level", "Logger", "Message", "SessionID", "ThreadID", "TimeStamp"]
    assert [entry["Level"] for entry in newest_first] == ["Info", "Info", "Info"]
    ids = [entry["ID"] for entry in newest_first]
    assert ids == sorted(ids, reverse=True)
    stamps = [entry["TimeStamp"] for entry in newest_first]
    assert stamps == sorted(stamps, reverse=True)
    today = datetime.datetime.now(datetime.timezone.utc)
    assert abs(datetime.datetime.fromisoformat(stamps[0].replace("Z", "+00:00")) - today) < datetime.timedelta(minutes=5)

    oldest_first = tm1.message_logs.get_entries(reverse=False, msg_contains=mark)
    assert oldest_first == newest_first[::-1]
    assert tm1.message_logs.get_entries(msg_contains=mark, top=2) == newest_first[:2]
    assert tm1.message_logs.get_entries(reverse=False, msg_contains=mark, top=1) == newest_first[2:]
    # The same through the server service.
    assert tm1.server.get_message_log_entries(msg_contains=mark, top=2) == newest_first[:2]


def test_the_message_log_without_a_filter_ends_with_the_latest_entries(tm1, mark):
    log(tm1, ("INFO", mark))
    latest = tm1.message_logs.get_entries(top=50)
    assert len(latest) == 50
    assert [entry for entry in latest if mark in entry["Message"]] != []
    ids = [entry["ID"] for entry in latest]
    assert ids == sorted(ids, reverse=True)


def test_the_message_log_is_searched_for_texts(tm1, mark):
    log(tm1, ("INFO", f"{mark} Apple Pie"), ("INFO", f"{mark} apple tart"), ("INFO", f"{mark} plum tart"))

    def found(**how):
        entries = tm1.message_logs.get_entries(reverse=False, **how)
        return [entry["Message"].split(" process=")[0][len(mark) + 1 :] for entry in entries]

    # Any case.
    assert found(msg_contains=f"{mark.upper()} APPLE") == ["Apple Pie", "apple tart"]
    # All of several, then any of several.
    assert found(msg_contains=[mark, "tart"]) == ["apple tart", "plum tart"]
    assert found(msg_contains=[mark, "apple", "tart"]) == ["apple tart"]
    assert found(msg_contains=[f"{mark} plum", f"{mark} apple pie"], msg_contains_operator="or") == [
        "Apple Pie",
        "plum tart",
    ]
    assert found(msg_contains=f"{mark} no such") == []
    with pytest.raises(ValueError):
        tm1.message_logs.get_entries(msg_contains=mark, msg_contains_operator="nor")


@pytest.mark.xfail(
    strict=True,
    reason="an entry a process writes with LogOutput('ERROR', ...) has the level Info (its level is in the text), "
    "and TM1py's filter on a level, by its number (Level eq 1), finds no entry at all",
)
def test_the_message_log_is_read_by_level(tm1, mark):
    log(tm1, ("INFO", f"{mark} fine"), ("ERROR", f"{mark} broken"), ("WARN", f"{mark} odd"))
    errors = tm1.message_logs.get_entries(level="ERROR", msg_contains=mark)
    assert [entry["Message"].split(" process=")[0] for entry in errors] == [f"{mark} broken"]
    assert errors[0]["Level"] == "Error"
    warnings = tm1.message_logs.get_entries(level="WARNING", msg_contains=mark)
    assert [entry["Message"].split(" process=")[0] for entry in warnings] == [f"{mark} odd"]


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=DATE_LITERAL)
def test_the_message_log_is_read_by_time(tm1, mark):
    before = datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(minutes=1)
    log(tm1, ("INFO", mark))
    after = datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(minutes=1)
    assert len(tm1.message_logs.get_entries(since=before, msg_contains=mark)) == 1
    assert len(tm1.message_logs.get_entries(since=before, until=after, msg_contains=mark)) == 1
    assert tm1.message_logs.get_entries(since=after, msg_contains=mark) == []
    assert tm1.message_logs.get_entries(until=before, msg_contains=mark) == []


@pytest.mark.xfail(
    strict=True,
    reason="the loggers have the server's own names (an entry of LogOutput has the logger 'saltydb_ti::output'), "
    "so a filter on a logger by the name TM1 gives it (TM1.TILogOutput) finds nothing",
)
def test_the_message_log_is_read_by_logger(tm1, mark):
    log(tm1, ("INFO", mark))
    entries = tm1.message_logs.get_entries(logger="TM1.TILogOutput", msg_contains=mark)
    assert len(entries) == 1


@pytest.mark.xfail(strict=True, raises=KeyError, reason=WITH_RETURN)
def test_the_client_writes_to_the_message_log(tm1, mark):
    tm1.message_logs.create_entry("INFO", f"{mark} by create_entry")
    tm1.server.write_to_message_log("WARN", f"{mark} by the server service")
    found = tm1.message_logs.get_entries(reverse=False, msg_contains=mark)
    assert [entry["Message"].split(" process=")[0] for entry in found] == [
        f"{mark} by create_entry",
        f"{mark} by the server service",
    ]


@pytest.mark.xfail(
    strict=True,
    raises=TM1pyRestException,
    reason="GET MessageLog()?$filter=... is answered 404 \"'MessageLog' is not a resource of this service.\"",
)
def test_the_last_message_of_a_process_is_read(tm1, mark):
    name = "Zimwick Talker"
    if tm1.processes.exists(name):
        tm1.processes.delete(name)
    tm1.processes.create(Process(name=name, prolog_procedure="nX = 1;"))
    try:
        tm1.processes.execute(name)
        assert name in tm1.message_logs.get_last_process_message(name)
    finally:
        tm1.processes.delete(name)


@pytest.mark.xfail(
    strict=True,
    raises=TM1pyRestException,
    reason="GET TailMessageLog() with Prefer: odata.track-changes is answered 404 "
    "\"'TailMessageLog' is not a resource of this service.\" (the same for TailTransactionLog and TailAuditLog)",
)
def test_only_what_is_new_in_the_message_log_is_fetched(tm1, mark):
    try:
        tm1.message_logs.initialize_delta_requests()
        log(tm1, ("INFO", mark))
        new = tm1.message_logs.execute_delta_request()
        assert [entry for entry in new if mark in entry["Message"]] != []
        assert [entry for entry in tm1.message_logs.execute_delta_request() if mark in entry["Message"]] == []
    finally:
        tm1.connection.remove_http_header("Prefer")


# --- The transaction log -----------------------------------------------------


@pytest.fixture
def pad(tm1):
    def remove():
        if tm1.cubes.exists(CUBE):
            tm1.cubes.delete(CUBE)
        for dimension in (ROW, GAUGE):
            if tm1.dimensions.exists(dimension):
                tm1.dimensions.delete(dimension)

    remove()
    tm1.dimensions.create(
        Dimension(ROW, [Hierarchy(ROW, ROW, [Element("Zim A", "Numeric"), Element("Zim B", "Numeric")])])
    )
    tm1.dimensions.create(Dimension(GAUGE, [Hierarchy(GAUGE, GAUGE, [Element("Count", "Numeric")])]))
    tm1.cubes.create(Cube(CUBE, [ROW, GAUGE]))
    yield tm1
    remove()


def test_the_changes_of_a_cube_are_read_from_the_transaction_log(pad):
    # (A cube of this name made and deleted before, by an earlier run against
    # the same server, has its changes in the log still: they are counted.)
    earlier = len(pad.transaction_logs.get_entries(cube=CUBE))
    pad.cells.write_value(11, CUBE, ("Zim A", "Count"))
    pad.cells.write_value(22, CUBE, ("Zim B", "Count"))
    pad.cells.write_value(33, CUBE, ("Zim A", "Count"))
    everything = pad.transaction_logs.get_entries(cube=CUBE)
    assert len(everything) == earlier + 3
    newest_first = everything[:3]
    assert [(entry["Cube"], entry["Tuple"], entry["NewValue"], entry["User"]) for entry in newest_first] == [
        (CUBE, ["Zim A", "Count"], 33, "Admin"),
        (CUBE, ["Zim B", "Count"], 22, "Admin"),
        (CUBE, ["Zim A", "Count"], 11, "Admin"),
    ]
    stamps = [entry["TimeStamp"] for entry in everything]
    assert stamps == sorted(stamps, reverse=True)
    assert pad.transaction_logs.get_entries(reverse=False, cube=CUBE)[earlier:] == newest_first[::-1]
    assert pad.transaction_logs.get_entries(cube=CUBE, top=1) == newest_first[:1]
    assert pad.transaction_logs.get_entries(cube=CUBE, user="Admin", top=2) == newest_first[:2]
    assert pad.transaction_logs.get_entries(cube=CUBE, user="Zimwick Nobody") == []
    assert pad.server.get_transaction_log_entries(cube=CUBE, top=1) == newest_first[:1]


@pytest.mark.xfail(
    strict=True,
    raises=TM1pyRestException,
    reason="a filter on the elements of a change, Tuple/any(e: e eq 'Zim B'), is refused "
    "(400 'The request is not valid.')",
)
def test_the_transaction_log_is_read_by_element(pad):
    pad.cells.write_value(11, CUBE, ("Zim A", "Count"))
    pad.cells.write_value(22, CUBE, ("Zim B", "Count"))
    entries = pad.transaction_logs.get_entries(cube=CUBE, element_tuple_filter={"Zim B": "eq"}, top=1)
    assert [(entry["Tuple"], entry["NewValue"]) for entry in entries] == [(["Zim B", "Count"], 22)]


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=DATE_LITERAL)
def test_the_transaction_log_is_read_by_time(pad):
    after = datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(minutes=1)
    pad.cells.write_value(11, CUBE, ("Zim A", "Count"))
    assert pad.transaction_logs.get_entries(cube=CUBE, since=after) == []
    newest = pad.transaction_logs.get_entries(cube=CUBE, until=after, top=1)
    assert [(entry["Tuple"], entry["NewValue"]) for entry in newest] == [(["Zim A", "Count"], 11)]


# --- The audit log -----------------------------------------------------------


def test_what_was_done_to_an_object_is_read_from_the_audit_log(tm1):
    name = f"Zimwick Audited {uuid.uuid4().int % 10**9:09d}"
    tm1.processes.create(Process(name=name, prolog_procedure="nX = 1;"))
    tm1.processes.delete(name)
    entries = tm1.audit_logs.get_entries(object_name=name)
    assert [(e["ObjectType"], e["ObjectName"], e["UserName"], e["Description"]) for e in entries] == [
        ("Process", name, "Admin", "Process saved"),
        ("Process", name, "Admin", "Process deleted"),
    ]
    assert tm1.audit_logs.get_entries(object_type="Process", object_name=name, user="Admin") == entries
    assert tm1.audit_logs.get_entries(object_type="Cube", object_name=name) == []
    assert tm1.audit_logs.get_entries(object_name=name, user="Zimwick Nobody") == []
    assert tm1.audit_logs.get_entries(object_name=name, top=1) == entries[:1]
    assert tm1.server.get_audit_log_entries(object_name=name) == entries


# --- The loggers -------------------------------------------------------------


def test_the_loggers_are_listed(tm1):
    loggers = tm1.loggers.get_all()
    assert all(sorted(logger) == ["Level", "Name"] for logger in loggers)
    names = tm1.loggers.get_all_names()
    assert names == [logger["Name"] for logger in loggers]
    assert tm1.loggers.exists(names[0])
    assert not tm1.loggers.exists("Zimwick.Nothing")
    assert tm1.loggers.get(names[0]) == loggers[0]


@pytest.mark.xfail(
    strict=True,
    raises=TM1pyRestException,
    reason="PATCH Loggers('name') {\"Level\": 4}, a level by its number as TM1py sends it, is refused "
    "(400 \"'Level' must be Off, Fatal, Error, Warning, Info or Debug.\")",
)
def test_the_level_of_a_logger_is_set(tm1):
    name = [n for n in tm1.loggers.get_all_names() if n.endswith(".Process")][0]
    was = tm1.loggers.get(name)["Level"]
    try:
        tm1.loggers.set_level(name, "DEBUG")
        assert tm1.loggers.get(name)["Level"] == "Debug"
    finally:
        tm1.connection.PATCH(f"/Loggers('{name}')", json.dumps({"Level": was}))


@pytest.mark.xfail(
    strict=True,
    reason="GET Loggers takes no notice of $filter: every logger comes back whatever is searched for",
)
def test_loggers_are_searched_by_name(tm1):
    names = tm1.loggers.get_all_names()
    wanted = [n for n in names if "process" in n.lower()]
    assert 0 < len(wanted) < len(names)
    assert [logger["Name"] for logger in tm1.loggers.search(wildcard="PROCESS")] == wanted
