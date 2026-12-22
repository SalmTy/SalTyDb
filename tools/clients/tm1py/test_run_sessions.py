"""Sessions and threads: list them, close a session, cancel a running thread.

A scenario that needs a second session signs in a second client; one that
needs a second user makes the user Kervish Guest and removes it again. The
long process is Kervish Slow (it sleeps for up to 60 seconds and is cancelled
after about one).
"""

import threading
import time

import pytest
import requests
from TM1py.Exceptions import TM1pyRestException
from TM1py.Objects import Process, User

from conftest import connect

pytestmark = pytest.mark.filterwarnings("ignore:Monitoring Service will be moved")

GUEST = "Kervish Guest"
# (Made up for these scenarios; the user exists for the length of one.)
GUEST_PASSWORD = "guest-Kervish-1"


def my_session(tm1):
    """The id of the client's own session (a plain request: TM1py's get_current reads a field
    `value` that the answer of ActiveSession does not have, on any server)."""
    return tm1.connection.GET("/ActiveSession").json()["ID"]


def answers(server, client):
    """Whether the session of a client is still good, asked with its cookie alone."""
    url = f"http://{server['address']}:{server['port']}/api/v1/ActiveUser"
    return requests.get(url, cookies=client.connection._s.cookies.get_dict(), timeout=30).status_code


def test_the_sessions_are_listed_with_their_users_and_threads(tm1, server):
    other = connect(server)
    try:
        mine, theirs = my_session(tm1), my_session(other)
        assert mine != theirs
        sessions = {session["ID"]: session for session in tm1.sessions.get_all()}
        assert mine in sessions and theirs in sessions
        assert sessions[mine]["User"] == {"Name": "Admin"}
        assert sessions[mine]["Active"] is True
        # The request that lists the sessions is the one thread of its session; the other session is idle.
        assert [(t["Type"], t["Name"], t["State"]) for t in sessions[mine]["Threads"]] == [("User", "Admin", "Run")]
        assert sessions[mine]["Threads"][0]["Function"].endswith("/Sessions")
        assert sessions[theirs]["Threads"] == []

        bare = {session["ID"]: session for session in tm1.sessions.get_all(include_user=False, include_threads=False)}
        assert sorted(bare[mine]) == ["Active", "Context", "ID"]
        users_only = {session["ID"]: session for session in tm1.sessions.get_all(include_threads=False)}
        assert "Threads" not in users_only[theirs] and users_only[theirs]["User"] == {"Name": "Admin"}
        assert {session["ID"] for session in tm1.monitoring.get_sessions()} >= {mine, theirs}
    finally:
        other.logout()
    assert theirs not in [session["ID"] for session in tm1.sessions.get_all(include_threads=False)]


@pytest.mark.xfail(
    strict=True,
    reason="the Context of a session stays empty: what the client names itself in the TM1-SessionContext header "
    "(TM1py sends 'TM1py', or the session_context it is given) is not kept",
)
def test_a_session_shows_what_the_client_calls_itself(tm1, server):
    named = connect(server, session_context="Kervish Desk")
    try:
        contexts = {session["ID"]: session["Context"] for session in tm1.sessions.get_all(include_threads=False)}
        assert contexts[my_session(tm1)] == "TM1py"
        assert contexts[my_session(named)] == "Kervish Desk"
    finally:
        named.logout()


def test_a_session_is_closed_by_its_id(tm1, server):
    other = connect(server)
    try:
        theirs = my_session(other)
        assert answers(server, other) == 200
        assert tm1.sessions.close(theirs).status_code == 204
        assert answers(server, other) == 401
        assert theirs not in [session["ID"] for session in tm1.sessions.get_all(include_threads=False)]
        # TM1py signs in again by itself at the next call: a new session.
        assert other.whoami.name == "Admin"
        assert my_session(other) != theirs
        # The monitoring service closes one the same way.
        again = my_session(other)
        tm1.monitoring.close_session(again)
        assert again not in [session["ID"] for session in tm1.sessions.get_all(include_threads=False)]
    finally:
        other.logout()
    with pytest.raises(TM1pyRestException) as missing:
        tm1.sessions.close(987654321)
    assert missing.value.status_code == 404


def test_closing_all_sessions_closes_those_of_the_other_users_only(tm1, server):
    tm1.security.create_user(User(name=GUEST, groups=[], password=GUEST_PASSWORD))
    guest = second_admin = None
    try:
        guest = connect({**server, "user": GUEST, "password": GUEST_PASSWORD})
        second_admin = connect(server)
        assert answers(server, guest) == 200
        closed = tm1.sessions.close_all()
        assert [session["User"]["Name"] for session in closed] == [GUEST]
        assert answers(server, guest) == 401
        # The sessions of the user who asked, this one and the other, stay.
        assert answers(server, second_admin) == 200
        assert tm1.whoami.name == "Admin"
    finally:
        for client in (guest, second_admin):
            if client is not None:
                client.logout()
        tm1.connection.DELETE(f"/Users('{GUEST}')")


@pytest.mark.xfail(
    strict=True,
    raises=TM1pyRestException,
    reason="GET ActiveSession/Threads is answered 404 \"'Threads' is not a property or action of Session.\" "
    "(ActiveSession?$expand=Threads is answered)",
)
def test_the_threads_of_the_clients_own_session_are_listed(tm1):
    # The request itself is filtered out by its name; nothing else runs in this session.
    assert tm1.sessions.get_threads_for_current() == []
    assert tm1.sessions.get_threads_for_current(exclude_idle=False) == []
    assert tm1.monitoring.get_active_session_threads() == []


def test_the_threads_are_listed(tm1):
    threads = tm1.threads.get_all()
    own = [t for t in threads if t["Function"].endswith("/Threads")]
    assert len(own) == 1
    assert (own[0]["Type"], own[0]["Name"], own[0]["State"]) == ("User", "Admin", "Run")
    assert sorted(own[0]) == [
        "Context",
        "ElapsedTime",
        "Function",
        "ID",
        "IXLocks",
        "Info",
        "Name",
        "ObjectName",
        "ObjectType",
        "RLocks",
        "State",
        "Type",
        "WLocks",
        "WaitTime",
    ]
    assert all(t["State"] != "Idle" for t in tm1.threads.get_active())
    assert [t["Function"] for t in tm1.monitoring.get_threads() if t["Function"].endswith("/Threads")] != []
    assert all(t["State"] != "Idle" for t in tm1.monitoring.get_active_threads())
    with pytest.raises(TM1pyRestException) as missing:
        tm1.threads.cancel(987654321)
    assert missing.value.status_code == 404


def test_a_running_process_is_seen_as_a_thread_and_cancelled(tm1, server):
    if tm1.processes.exists("Kervish Slow"):
        tm1.processes.delete("Kervish Slow")
    tm1.processes.create(
        Process(name="Kervish Slow", prolog_procedure="i = 0;\r\nWHILE(i < 600);\r\n  Sleep(100);\r\n  i = i + 1;\r\nEND;")
    )
    ended = {}

    def run():
        worker = connect(server)
        started = time.monotonic()
        try:
            worker.processes.execute("Kervish Slow")
            ended["how"] = "it ran to its end"
        except TM1pyRestException as refused:
            ended["how"] = refused
        ended["seconds"] = time.monotonic() - started
        worker.logout()

    running = threading.Thread(target=run)
    running.start()
    try:
        slow = []
        for _ in range(100):
            slow = [t for t in tm1.threads.get_active() if "Kervish Slow" in t["Function"]]
            if slow:
                break
            time.sleep(0.1)
        assert len(slow) == 1
        assert (slow[0]["Type"], slow[0]["Name"], slow[0]["State"]) == ("User", "Admin", "Run")
        assert slow[0]["Function"].endswith("/Processes('Kervish Slow')/tm1.Execute")
        assert tm1.threads.cancel(slow[0]["ID"]).status_code == 204
    finally:
        running.join(90)
    try:
        assert not running.is_alive()
        # It was told so, long before its 60 seconds were over.
        assert isinstance(ended["how"], TM1pyRestException), ended["how"]
        assert ended["how"].status_code >= 400
        assert ended["seconds"] < 30
        assert [t for t in tm1.threads.get_all() if "Kervish Slow" in t["Function"]] == []
    finally:
        tm1.processes.delete("Kervish Slow")


def test_cancelling_all_running_threads_leaves_the_askers_own(tm1):
    # Nothing else runs: there is nothing to cancel, and the client still works.
    cancelled = [t for t in tm1.threads.cancel_all_running() if not t["Function"].endswith("/Threads")]
    assert cancelled == []
    again = [t for t in tm1.monitoring.cancel_all_running_threads() if not t["Function"].endswith("/Threads")]
    assert again == []
    assert tm1.whoami.name == "Admin"
