"""Users and groups: create, list, sign in, change a password, membership,
who is active, delete.

Everything made here is named Flumph ... (groups) or Dorrit ... (users) and
is removed by the scenario that made it. TM1py finds a user or a group by
`$filter=tolower(replace(Name, ' ', '')) eq '...'` before it reads, changes
or deletes one; the server refuses replace(), so those scenarios are marked
and the cleaning up is done with plain DELETE requests.
"""

import pytest
import requests
from TM1py.Exceptions import TM1pyRestException
from TM1py.Objects import User
from TM1py.Objects.User import UserType

from conftest import connect

READERS, WRITERS = "Flumph Readers", "Flumph Writers"
DORRIT = "Dorrit Flumph"
# (Made up for these scenarios; the user exists for the length of one.)
FIRST, SECOND = "first-Flumph-1", "second-Flumph-2"

REPLACE = (
    "TM1py first looks the name up with $filter=tolower(replace(Name, ' ', '')) eq '...', and the $filter function "
    "replace() is refused (400 'Function replace unknown or currently not supported!')"
)


def sweep(tm1):
    """Takes away what these scenarios make, with plain requests."""
    for user in tm1.security.get_all_user_names():
        if user.startswith("Dorrit"):
            tm1.connection.DELETE(f"/Users('{user}')")
    for group in tm1.security.get_all_groups():
        if group.startswith("Flumph"):
            tm1.connection.DELETE(f"/Groups('{group}')")


@pytest.fixture
def admin(tm1):
    sweep(tm1)
    yield tm1
    sweep(tm1)


@pytest.fixture
def dorrit(admin):
    """The administrator's client, with two groups and a user in the first of them."""
    admin.security.create_group(READERS)
    admin.security.create_group(WRITERS)
    admin.security.create_user(User(name=DORRIT, groups=[READERS], password=FIRST, friendly_name="Dorrit F"))
    return admin


def sign_in(server, password, user=DORRIT):
    return connect({**server, "user": user, "password": password})


def test_groups_are_created_and_listed(admin):
    assert not admin.security.group_exists(READERS)
    assert admin.security.create_group(READERS).status_code == 201
    admin.security.create_group(WRITERS)
    assert admin.security.group_exists(READERS)
    assert admin.security.group_exists("FLUMPH READERS")
    assert not admin.security.group_exists("Flumph Nobody")
    groups = admin.security.get_all_groups()
    assert groups[:4] == ["ADMIN", "DataAdmin", "SecurityAdmin", "OperationsAdmin"]
    assert READERS in groups and WRITERS in groups
    custom = admin.security.get_custom_security_groups()
    assert READERS in custom and WRITERS in custom
    assert not {"ADMIN", "DataAdmin", "SecurityAdmin", "OperationsAdmin"} & set(custom)


def test_a_user_is_created_and_listed(dorrit):
    assert dorrit.security.user_exists(DORRIT)
    assert dorrit.security.user_exists("dorrit flumph")
    assert not dorrit.security.user_exists("Dorrit Nobody")
    assert DORRIT in dorrit.security.get_all_user_names()

    listed = {user.name: user for user in dorrit.security.get_all_users()}[DORRIT]
    assert listed.friendly_name == "Dorrit F"
    assert listed.groups == [READERS]
    assert listed.user_type == UserType.User
    assert listed.enabled is True
    # (A password is never given back.)
    assert listed.password is None
    assert not listed.is_admin

    also = {user.name: user for user in dorrit.users.get_all()}[DORRIT]
    assert also.groups == [READERS]


def test_the_users_of_a_group_are_listed(dorrit):
    assert dorrit.security.get_user_names_from_group(READERS) == [DORRIT]
    assert [(user.name, user.groups) for user in dorrit.security.get_users_from_group(READERS)] == [
        (DORRIT, [READERS])
    ]
    assert dorrit.security.get_user_names_from_group(WRITERS) == []


def test_the_new_user_signs_in_and_is_no_administrator(dorrit, server):
    client = sign_in(server, FIRST)
    try:
        assert client.whoami.name == DORRIT
        assert client.connection.is_admin is False
        assert client.connection.is_data_admin is False
        assert client.connection.is_security_admin is False
        assert client.connection.is_ops_admin is False
        me = client.security.get_current_user()
        assert (me.name, me.groups, me.user_type) == (DORRIT, [READERS], UserType.User)
        # What only an administrator may do is refused.
        with pytest.raises(TM1pyRestException) as refused:
            client.connection.POST("/Groups", '{"Name": "Flumph Sneaked"}')
        # (Refused as TM1 refuses it: a 400 that names the missing right.)
        assert refused.value.status_code == 400
        assert "ObjectSecurityNoAdminRights" in refused.value.response
    finally:
        client.logout()
    assert not dorrit.security.group_exists("Flumph Sneaked")


def test_a_user_in_the_administrators_group_is_an_administrator(admin, server):
    admin.security.create_user(User(name="Dorrit Boss", groups=["ADMIN"], password=FIRST))
    listed = {user.name: user for user in admin.security.get_all_users()}["Dorrit Boss"]
    assert listed.user_type == UserType.Admin and listed.is_admin
    client = sign_in(server, FIRST, user="Dorrit Boss")
    try:
        assert client.connection.is_admin is True
        client.security.create_group(READERS)
    finally:
        client.logout()
    assert admin.security.group_exists(READERS)


def test_a_password_is_changed(dorrit, server):
    sign_in(server, FIRST).logout()
    assert dorrit.security.update_user_password(DORRIT, SECOND).status_code == 200
    with pytest.raises(TM1pyRestException) as refused:
        sign_in(server, FIRST)
    assert refused.value.status_code == 401
    client = sign_in(server, SECOND)
    assert client.whoami.name == DORRIT
    client.logout()


def test_who_is_active_is_told(dorrit, server):
    assert dorrit.users.is_active("Admin") is True
    assert dorrit.users.is_active(DORRIT) is False
    assert dorrit.monitoring.user_is_active(DORRIT) is False
    assert DORRIT not in [user.name for user in dorrit.users.get_active()]
    client = sign_in(server, FIRST)
    try:
        assert dorrit.users.is_active(DORRIT) is True
        active = [user.name for user in dorrit.users.get_active()]
        assert "Admin" in active and DORRIT in active
        assert DORRIT in [user.name for user in dorrit.monitoring.get_active_users()]
    finally:
        client.logout()
    assert dorrit.users.is_active(DORRIT) is False
    assert dorrit.users.get_current().name == "Admin"
    assert dorrit.monitoring.get_current_user().name == "Admin"


def test_the_read_only_users_are_asked_for(dorrit):
    # (An MDX query on the cube of the users' properties: nobody is read-only here.)
    assert DORRIT not in dorrit.security.get_read_only_users()
    assert "Admin" not in dorrit.security.get_read_only_users()


def test_security_is_refreshed_by_a_line_of_code(admin):
    assert admin.processes.execute_ti_code(["SecurityRefresh;"]).status_code == 204


@pytest.mark.xfail(
    strict=True,
    raises=TM1pyRestException,
    reason="TM1py hands the statement 'SecurityRefresh;' over as a text where a list of lines is taken, so it "
    "arrives with a line break after every letter (S, e, c, ...); the server reads 'S' as a function name "
    "(400 ProcessAborted). TM1py ships this call and its own tests run it against TM1, whose compiler "
    "must take no notice of white space inside a name (not checked against TM1 in this work)",
)
def test_security_is_refreshed_by_tm1pys_own_call(admin):
    assert admin.security.security_refresh().status_code == 204


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=REPLACE)
def test_a_user_is_read_by_name(dorrit):
    user = dorrit.security.get_user("dorrit flumph")
    assert (user.name, user.friendly_name, user.groups, user.enabled) == (DORRIT, "Dorrit F", [READERS], True)
    assert dorrit.security.determine_actual_user_name("DORRITFLUMPH") == DORRIT
    assert dorrit.security.determine_actual_group_name("flumphwriters") == WRITERS


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=REPLACE)
def test_a_user_is_changed_and_disabled(dorrit, server):
    user = dorrit.security.get_user(DORRIT)
    user.friendly_name = "Dorrit Renamed"
    user.enabled = False
    user.add_group(WRITERS)
    user.remove_group(READERS)
    dorrit.security.update_user(user)
    read = dorrit.security.get_user(DORRIT)
    assert (read.friendly_name, read.groups, read.enabled) == ("Dorrit Renamed", [WRITERS], False)
    with pytest.raises(TM1pyRestException) as refused:
        sign_in(server, FIRST)
    assert refused.value.status_code == 401


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=REPLACE)
def test_a_user_is_put_into_groups_and_taken_out(dorrit):
    assert dorrit.security.get_groups(DORRIT) == [READERS]
    dorrit.security.add_user_to_groups(DORRIT, [WRITERS])
    assert sorted(dorrit.security.get_groups(DORRIT)) == [READERS, WRITERS]
    # Already in both: nothing is sent.
    assert dorrit.security.add_user_to_groups(DORRIT, [READERS, WRITERS]) is None
    dorrit.security.remove_user_from_group(READERS, DORRIT)
    assert dorrit.security.get_groups(DORRIT) == [WRITERS]
    assert dorrit.security.get_user_names_from_group(READERS) == []


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=REPLACE)
def test_a_user_and_a_group_are_deleted(dorrit):
    assert dorrit.security.delete_user(DORRIT).status_code == 204
    assert not dorrit.security.user_exists(DORRIT)
    assert dorrit.security.delete_group(READERS).status_code == 204
    assert not dorrit.security.group_exists(READERS)
    assert READERS not in dorrit.security.get_all_groups()


def test_a_user_and_a_group_are_deleted_by_plain_requests(dorrit, server):
    # (Not TM1py's own call, which is the scenario above: what it sends once the name is found.)
    assert dorrit.connection.DELETE(f"/Users('{DORRIT}')").status_code == 204
    assert not dorrit.security.user_exists(DORRIT)
    assert DORRIT not in dorrit.security.get_all_user_names()
    with pytest.raises(TM1pyRestException) as refused:
        sign_in(server, FIRST)
    assert refused.value.status_code == 401
    assert dorrit.connection.DELETE(f"/Groups('{READERS}')").status_code == 204
    assert not dorrit.security.group_exists(READERS)


@pytest.mark.xfail(
    strict=True,
    raises=TM1pyRestException,
    reason="POST Users('u')/tm1.Disconnect is answered 404 \"'tm1.Disconnect' is not a property or action of User.\"",
)
def test_a_user_is_disconnected(dorrit, server):
    client = sign_in(server, FIRST)
    cookies = client.connection._s.cookies.get_dict()
    url = f"http://{server['address']}:{server['port']}/api/v1/ActiveUser"
    try:
        assert requests.get(url, cookies=cookies, timeout=30).status_code == 200
        assert dorrit.users.disconnect(DORRIT).status_code == 204
        assert requests.get(url, cookies=cookies, timeout=30).status_code == 401
        assert dorrit.users.is_active(DORRIT) is False
    finally:
        client.logout()
