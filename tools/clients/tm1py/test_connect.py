"""Connecting: sign in, who am I, the version, a list of cubes, sign out."""

import pytest
import requests
from TM1py.Exceptions import TM1pyRestException
from TM1py.Utils import verify_version

from conftest import connect


def test_the_client_is_constructed_and_signed_in(tm1):
    # (Constructing it reads the version and builds every service: it fails
    # against a server that does not answer with a TM1 version number.)
    assert tm1.connection.is_connected()


def test_the_version_reads_as_tm1_11(tm1):
    version = tm1.version
    assert version == tm1.configuration.get_product_version()
    assert verify_version(required_version="11.8", version=version)
    assert not verify_version(required_version="12", version=version)
    # The form TM1py cuts digits out of: only digits between the dots.
    assert all(part.isdigit() for part in version.split(".")), version


def test_who_am_i(tm1, server):
    assert tm1.whoami.name == server["user"]
    assert tm1.security.get_current_user().name == server["user"]
    assert tm1.connection.is_admin


def test_the_server_names_its_database(tm1, server):
    assert tm1.configuration.get_server_name() == server["database"]
    assert tm1.server.get_server_name() == server["database"]


def test_the_session_is_kept_under_the_cookie_tm1py_looks_for(tm1):
    # TM1py finds its session under TM1's cookie name only; with it, it
    # stops sending the password with every request.
    assert tm1.connection.session_id
    assert "Authorization" not in tm1.connection._s.headers
    first = tm1.connection.session_id
    tm1.cubes.get_all_names()
    assert tm1.connection.session_id == first


def test_the_cubes_and_dimensions_are_listed(tm1, server):
    assert server["cube"] in tm1.cubes.get_all_names()
    assert server["cube"] in [cube.name for cube in tm1.cubes.get_model_cubes()]
    names = tm1.dimensions.get_all_names()
    for dimension in server["dimensions"]:
        assert dimension in names
    assert tm1.cubes.get_dimension_names(server["cube"]) == server["dimensions"]


def test_what_tm1py_asks_at_connect_is_answered(tm1):
    assert tm1.connection.sandboxing_disabled is False


def test_signing_out_ends_the_session(server):
    tm1 = connect(server)
    session = tm1.connection.session_id
    cookies = tm1.connection._s.cookies.get_dict()
    url = f"http://{server['address']}:{server['port']}/api/v1/ActiveUser"
    assert requests.get(url, cookies=cookies, timeout=30).status_code == 200
    tm1.logout()
    assert session
    assert requests.get(url, cookies=cookies, timeout=30).status_code == 401


def test_a_wrong_password_is_refused(server):
    with pytest.raises(TM1pyRestException) as refused:
        connect({**server, "password": server["password"] + "x"})
    assert refused.value.status_code == 401
