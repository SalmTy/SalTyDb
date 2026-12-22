"""Element security, read: the rights of a group on the elements of a
dimension, as written into its security cube, and what a user of that group
is then shown of the dimension.

The dimension (Plonkhart), the group (Plonk Readers) and its rights:

    Plonk Sum   (consolidated)   READ
        Plonk A  x 1             READ
        Plonk B  x 1             NONE
        Plonk C  x 1             WRITE
        Plonk D  x 1             (nothing written)

The user Plonk Visitor is in that group and no other.
"""

import secrets

import pytest
from TM1py.Exceptions import TM1pyRestException
from TM1py.Objects import Cube, Dimension, Element, Hierarchy, User

from conftest import connect

D = "Plonkhart"
CUBE = "}ElementSecurity_" + D
GROUP = "Plonk Readers"
USER = "Plonk Visitor"
LEAVES = ["Plonk A", "Plonk B", "Plonk C", "Plonk D"]
RIGHTS = {
    ("Plonk Sum", GROUP): "READ",
    ("Plonk A", GROUP): "READ",
    ("Plonk B", GROUP): "NONE",
    ("Plonk C", GROUP): "WRITE",
}

CODE_A_CHARACTER_A_LINE = (
    "server gap, or a quirk of the reference server (NOT ESTABLISHED which): SecurityService.security_refresh gives "
    "execute_ti_code the string 'SecurityRefresh;' where it takes a list of lines (SecurityService.py:222-227), so "
    "the process's prolog has one character on each line ('S\\r\\ne\\r\\nc...'); answered 400, code 278, ProcessAborted, 'Invalid function name "
    "\"S\"'. A client written for the reference server calls it after writing rights into a security cube"
)


def remove(tm1):
    if tm1.cubes.exists(CUBE):
        tm1.cubes.delete(CUBE)
    if tm1.dimensions.exists(D):
        tm1.dimensions.delete(D)
    # (Not security.delete_user and delete_group: they look the name up with a
    # $filter that is another scenario's subject.)
    for url in (f"/Users('{USER}')", f"/Groups('{GROUP}')"):
        try:
            tm1.connection.DELETE(url)
        except TM1pyRestException as missing:
            assert missing.status_code == 404


@pytest.fixture
def plonkhart(tm1):
    """The dimension, the group and the user, without the security cube: gone afterwards."""
    remove(tm1)
    elements = [Element("Plonk Sum", "Consolidated")] + [Element(name, "Numeric") for name in LEAVES]
    edges = {("Plonk Sum", name): 1 for name in LEAVES}
    tm1.dimensions.create(Dimension(D, [Hierarchy(D, D, elements=elements, edges=edges)]))
    tm1.security.create_group(GROUP)
    password = secrets.token_urlsafe(18)
    tm1.security.create_user(User(USER, groups=[GROUP], password=password))
    yield password
    remove(tm1)


@pytest.fixture
def secured(tm1, plonkhart):
    """The same with the security cube and the rights of the table above."""
    tm1.cubes.create(Cube(CUBE, [D, "}Groups"]))
    tm1.cells.write_values(CUBE, RIGHTS)
    return plonkhart


@pytest.fixture
def visitor(server, plonkhart):
    """The user of the group, signed in."""
    other = connect({**server, "user": USER, "password": plonkhart})
    yield other
    other.logout()


def test_the_rights_are_read_back_as_written(tm1, secured):
    assert tm1.cubes.exists(CUBE)
    assert tm1.cubes.get_dimension_names(CUBE) == [D, "}Groups"]
    assert GROUP in tm1.elements.get_element_names("}Groups", "}Groups")

    def right(element, group=GROUP):
        return tm1.cells.get_value(CUBE, f"{element},{group}")

    assert right("Plonk Sum") == "READ"
    assert right("Plonk A") == "READ"
    assert right("Plonk B") == "NONE"
    assert right("Plonk C") == "WRITE"
    assert right("Plonk D") == ""
    assert right("Plonk A", "ADMIN") == ""

    # The whole column of the group in one query.
    rows = tm1.cells.execute_mdx_rows_and_values(
        "SELECT {[Plonkhart].[Plonkhart].Members} ON ROWS, {[}Groups].[}Groups].[Plonk Readers]} ON COLUMNS "
        "FROM [}ElementSecurity_Plonkhart]",
        element_unique_names=False,
    )
    assert {row[0]: values for row, values in rows.items()} == {
        "Plonk Sum": ["READ"],
        "Plonk A": ["READ"],
        "Plonk B": ["NONE"],
        "Plonk C": ["WRITE"],
        "Plonk D": [""],
    }
    # Only the elements with a right.
    rows = tm1.cells.execute_mdx_rows_and_values(
        "SELECT NON EMPTY {[Plonkhart].[Plonkhart].Members} ON ROWS, {[}Groups].[}Groups].[Plonk Readers]} ON COLUMNS "
        "FROM [}ElementSecurity_Plonkhart]",
        element_unique_names=False,
    )
    assert sorted(row[0] for row in rows) == ["Plonk A", "Plonk B", "Plonk C", "Plonk Sum"]


def test_without_a_security_cube_a_user_is_shown_every_element(tm1, plonkhart, visitor):
    assert not tm1.cubes.exists(CUBE)
    assert not visitor.connection.is_admin
    assert visitor.elements.get_element_names(D, D) == ["Plonk Sum"] + LEAVES
    assert visitor.elements.get_number_of_elements(D, D) == 5


def test_a_user_is_shown_the_elements_its_group_may_read(tm1, secured, visitor):
    # READ and WRITE show an element; NONE and nothing written hide it.
    assert visitor.elements.get_element_names(D, D) == ["Plonk Sum", "Plonk A", "Plonk C"]
    assert visitor.elements.get_number_of_elements(D, D) == 3
    assert visitor.elements.get_leaf_element_names(D, D) == ["Plonk A", "Plonk C"]
    assert visitor.elements.exists(D, D, "Plonk A")
    assert not visitor.elements.exists(D, D, "Plonk B")
    assert not visitor.elements.exists(D, D, "Plonk D")
    assert visitor.elements.get(D, D, "Plonk C").name == "Plonk C"
    with pytest.raises(TM1pyRestException) as hidden:
        visitor.elements.get(D, D, "Plonk B")
    assert hidden.value.status_code == 404

    # Nor through the edges, the hierarchy as a whole or a set.
    assert visitor.elements.get_edges(D, D) == {("Plonk Sum", "Plonk A"): 1, ("Plonk Sum", "Plonk C"): 1}
    hierarchy = visitor.hierarchies.get(D, D)
    assert [e.name for e in hierarchy] == ["Plonk Sum", "Plonk A", "Plonk C"]
    assert dict(hierarchy.edges.items()) == {("Plonk Sum", "Plonk A"): 1, ("Plonk Sum", "Plonk C"): 1}
    assert visitor.elements.execute_set_mdx_element_names("{[Plonkhart].[Plonkhart].[Plonk Sum].Children}") == [
        "Plonk A",
        "Plonk C",
    ]
    assert visitor.elements.get_members_under_consolidation(D, D, "Plonk Sum", max_depth=2) == ["Plonk A", "Plonk C"]
    assert visitor.elements.get_parents(D, D, "Plonk A") == ["Plonk Sum"]

    # The administrator is shown all of them.
    assert tm1.elements.get_element_names(D, D) == ["Plonk Sum"] + LEAVES


def test_a_right_written_counts_at_once(tm1, secured, visitor):
    assert visitor.elements.get_element_names(D, D) == ["Plonk Sum", "Plonk A", "Plonk C"]

    tm1.cells.write_values(CUBE, {("Plonk B", GROUP): "READ", ("Plonk A", GROUP): "NONE", ("Plonk D", GROUP): "RESERVE"})

    assert visitor.elements.get_element_names(D, D) == ["Plonk Sum", "Plonk B", "Plonk C", "Plonk D"]
    # Taken away again: hidden again.
    tm1.cells.write_values(CUBE, {("Plonk B", GROUP): ""})
    assert visitor.elements.get_element_names(D, D) == ["Plonk Sum", "Plonk C", "Plonk D"]


@pytest.mark.xfail(strict=True, reason=CODE_A_CHARACTER_A_LINE)
def test_the_rights_are_refreshed_after_they_were_written(tm1, secured, visitor):
    tm1.cells.write_values(CUBE, {("Plonk B", GROUP): "READ"})
    tm1.security.security_refresh()
    assert visitor.elements.get_element_names(D, D) == ["Plonk Sum", "Plonk A", "Plonk B", "Plonk C"]


def test_a_user_does_not_see_the_security_cube_and_changes_no_element(tm1, secured, visitor):
    assert not visitor.cubes.exists(CUBE)
    assert CUBE not in visitor.cubes.get_all_names()
    assert D in visitor.dimensions.get_all_names()

    with pytest.raises(TM1pyRestException) as refused:
        visitor.elements.create(D, D, Element("Plonk E", "Numeric"))
    assert 400 <= refused.value.status_code < 500
    # (WRITE on an element is a right on its cells, not on the dimension.)
    with pytest.raises(TM1pyRestException) as refused:
        visitor.elements.delete(D, D, "Plonk C")
    assert 400 <= refused.value.status_code < 500
    assert tm1.elements.get_element_names(D, D) == ["Plonk Sum"] + LEAVES


def test_the_rights_go_with_the_security_cube(tm1, secured, visitor):
    assert visitor.elements.get_number_of_elements(D, D) == 3
    tm1.cubes.delete(CUBE)
    assert visitor.elements.get_element_names(D, D) == ["Plonk Sum"] + LEAVES
