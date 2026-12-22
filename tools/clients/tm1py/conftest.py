"""What the scenarios share: where the server is, and a signed-in client.

The server is the one tools/clients/run.mjs started for the run; it says
where it is through the environment. Run by hand against a server of your
own, the same variables are read (never a server whose data matters: the
scenarios create and delete objects).

The server must have `Server.ReferenceClients` on: TM1py reads a TM1 version
number out of `Configuration/ProductVersion` and cannot be constructed
without one.
"""

import os
import urllib.request

import pytest
from TM1py import TM1Service


def _setting(name):
    value = os.environ.get(name)
    if value is None:
        pytest.exit(f"{name} is not set: run these scenarios through node tools/clients/run.mjs", returncode=1)
    return value


def pytest_runtest_logstart(nodeid, location):
    """Says where a scenario begins to the proxy that records the run, when there is one."""
    mark = os.environ.get("SALTYDB_CLIENT_MARK")
    if mark:
        urllib.request.urlopen(urllib.request.Request(mark, data=nodeid.encode("utf-8"), method="POST"), timeout=10).close()


@pytest.fixture(scope="session")
def server():
    """Where the server is and what was put into it."""
    return {
        "address": _setting("SALTYDB_CLIENT_ADDRESS"),
        "port": int(_setting("SALTYDB_CLIENT_PORT")),
        # (What the server says it listens on: another port when the run is recorded through a proxy.)
        "server_port": int(os.environ.get("SALTYDB_CLIENT_SERVER_PORT") or _setting("SALTYDB_CLIENT_PORT")),
        "user": _setting("SALTYDB_CLIENT_USER"),
        "password": _setting("SALTYDB_CLIENT_PASSWORD"),
        "database": _setting("SALTYDB_CLIENT_DATABASE"),
        "cube": _setting("SALTYDB_CLIENT_CUBE"),
        "dimensions": _setting("SALTYDB_CLIENT_DIMENSIONS").split(","),
    }


def connect(server, **more):
    """A new signed-in client (the caller signs it out)."""
    return TM1Service(
        address=server["address"],
        port=server["port"],
        ssl=False,
        user=server["user"],
        password=server["password"],
        **more,
    )


@pytest.fixture
def tm1(server):
    """A signed-in client, signed out when the scenario is done."""
    service = connect(server)
    yield service
    service.logout()
