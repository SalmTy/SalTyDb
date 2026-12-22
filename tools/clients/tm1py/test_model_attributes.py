"""Element attributes: the three types (text, number, alias), their values
written through the attribute cube and read back, elements found by an
alias, elements filtered by a value.

The dimension all scenarios start from (Mubbleth), and the values the
`valued` scenarios write:

    element     type          Mub Shade   Mub Weight   Mub Code (alias)
    Mub Red     numeric       dark        2.5          R1
    Mub Green   numeric       pale        1            G 2
    Mub Blue    numeric       dark
    Mub Label   string                                 LBL
    Mub All     consolidated  mixed       40           Everything

    Mub All = Mub Red + Mub Green + Mub Blue
"""

import pytest
from TM1py.Exceptions import TM1pyRestException
from TM1py.Objects import Dimension, Element, ElementAttribute, Hierarchy

D = "Mubbleth"
CUBE = "}ElementAttributes_" + D

ELEMENTS = [
    ("Mub Red", "Numeric"),
    ("Mub Green", "Numeric"),
    ("Mub Blue", "Numeric"),
    ("Mub Label", "String"),
    ("Mub All", "Consolidated"),
]
NAMES = [name for name, _ in ELEMENTS]
EDGES = {("Mub All", "Mub Red"): 1, ("Mub All", "Mub Green"): 1, ("Mub All", "Mub Blue"): 1}
ATTRIBUTES = [("Mub Shade", "String"), ("Mub Weight", "Numeric"), ("Mub Code", "Alias")]
VALUES = {
    ("Mub Red", "Mub Shade"): "dark",
    ("Mub Red", "Mub Weight"): 2.5,
    ("Mub Red", "Mub Code"): "R1",
    ("Mub Green", "Mub Shade"): "pale",
    ("Mub Green", "Mub Weight"): 1,
    ("Mub Green", "Mub Code"): "G 2",
    ("Mub Blue", "Mub Shade"): "dark",
    ("Mub Label", "Mub Code"): "LBL",
    ("Mub All", "Mub Shade"): "mixed",
    ("Mub All", "Mub Weight"): 40,
    ("Mub All", "Mub Code"): "Everything",
}

ATTRIBUTE_THROUGH_CONTROL_DIMENSION = (
    "server gap: TM1py deletes an attribute as an element of the control dimension, "
    "DELETE Dimensions('}ElementAttributes_d')/Hierarchies('}ElementAttributes_d')/Elements('a') "
    "(ElementService.delete_element_attribute, ElementService.py:1205-1227); answered 400, code 278, "
    "'Attribute control dimensions are maintained automatically.'"
)


@pytest.fixture
def mubbleth(tm1):
    """The dimension above without attributes, new for the scenario and gone after it."""
    if tm1.dimensions.exists(D):
        tm1.dimensions.delete(D)
    tm1.dimensions.create(Dimension(D, [Hierarchy(D, D, elements=[Element(n, t) for n, t in ELEMENTS], edges=EDGES)]))
    yield D
    if tm1.dimensions.exists(D):
        tm1.dimensions.delete(D)


@pytest.fixture
def valued(tm1, mubbleth):
    """The same with the three attributes and the values of the table above."""
    for name, kind in ATTRIBUTES:
        tm1.elements.create_element_attribute(D, D, ElementAttribute(name, kind))
    tm1.cells.write_values(CUBE, VALUES)
    return D


def value(tm1, element, attribute):
    return tm1.cells.get_value(CUBE, f"{element},{attribute}")


def test_attributes_of_the_three_types_are_made(tm1, mubbleth):
    assert tm1.elements.get_element_attributes(D, D) == []
    assert tm1.elements.attribute_cube_exists(D) is False

    for name, kind in ATTRIBUTES:
        assert tm1.elements.create_element_attribute(D, D, ElementAttribute(name, kind)).status_code == 201

    got = tm1.elements.get_element_attributes(D, D)
    assert [(a.name, a.attribute_type) for a in got] == ATTRIBUTES
    assert tm1.elements.get_element_attribute_names(D, D) == ["Mub Shade", "Mub Weight", "Mub Code"]
    assert tm1.elements.get_alias_element_attributes(D, D) == ["Mub Code"]
    assert [(a.name, a.attribute_type) for a in tm1.hierarchies.get(D, D).element_attributes] == ATTRIBUTES
    assert tm1.hierarchies.get_hierarchy_summary(D, D)["ElementAttributes"] == 3

    # They are kept in a cube of the dimension and a control dimension of the attributes.
    assert tm1.elements.attribute_cube_exists(D) is True
    assert tm1.cubes.get_dimension_names(CUBE) == [D, CUBE]
    assert dict(tm1.elements.get_element_types(CUBE, CUBE).items()) == {
        "Mub Shade": "String",
        "Mub Weight": "Numeric",
        "Mub Code": "String",
    }


def test_attributes_are_made_by_a_process(tm1, mubbleth):
    # (DimensionService.create_element_attributes_through_ti: one AttrInsert a line.)
    wanted = Dimension(D, [Hierarchy(D, D, element_attributes=[ElementAttribute(n, k) for n, k in ATTRIBUTES])])
    tm1.dimensions.create_element_attributes_through_ti(wanted)
    # (In whatever order: each is put in with no attribute named to stand before.)
    made = sorted((a.name, a.attribute_type) for a in tm1.elements.get_element_attributes(D, D))
    assert made == sorted(ATTRIBUTES)
    assert tm1.elements.get_alias_element_attributes(D, D) == ["Mub Code"]


def test_an_attribute_is_not_made_twice(tm1, mubbleth):
    tm1.elements.create_element_attribute(D, D, ElementAttribute("Mub Shade", "String"))
    for again in ("Mub Shade", "MUBSHADE", "mub  shade"):
        with pytest.raises(TM1pyRestException) as refused:
            tm1.elements.create_element_attribute(D, D, ElementAttribute(again, "Numeric"))
        assert refused.value.status_code == 400, again
    assert [(a.name, a.attribute_type) for a in tm1.elements.get_element_attributes(D, D)] == [("Mub Shade", "String")]


def test_values_are_written_through_the_attribute_cube_and_read_back(tm1, valued):
    assert value(tm1, "Mub Red", "Mub Shade") == "dark"
    assert value(tm1, "Mub Red", "Mub Weight") == 2.5
    assert value(tm1, "Mub Red", "Mub Code") == "R1"
    # A consolidation and a string element have attributes like any other.
    assert value(tm1, "Mub All", "Mub Shade") == "mixed"
    assert value(tm1, "Mub All", "Mub Weight") == 40
    assert value(tm1, "Mub Label", "Mub Code") == "LBL"
    # Nothing written: an empty text.
    assert value(tm1, "Mub Blue", "Mub Code") == ""
    assert value(tm1, "Mub Label", "Mub Shade") == ""

    # One value written on its own.
    assert tm1.cells.write_value("navy", CUBE, ("Mub Blue", "Mub Shade")).status_code == 204
    assert value(tm1, "Mub Blue", "Mub Shade") == "navy"
    assert value(tm1, "Mub Red", "Mub Shade") == "dark"


def test_an_element_is_read_with_its_attributes(tm1, valued):
    red = tm1.elements.get(D, D, "Mub Red").element_attributes
    assert {name: red[name] for name, _ in ATTRIBUTES} == {"Mub Shade": "dark", "Mub Weight": 2.5, "Mub Code": "R1"}
    everything = tm1.elements.get(D, D, "Mub All").element_attributes
    assert {name: everything[name] for name, _ in ATTRIBUTES} == {
        "Mub Shade": "mixed",
        "Mub Weight": 40,
        "Mub Code": "Everything",
    }
    # In a list of elements, too.
    numbers = {e.name: e.element_attributes["Mub Shade"] for e in tm1.elements.get_numeric_elements(D, D)}
    assert numbers == {"Mub Red": "dark", "Mub Green": "pale", "Mub Blue": "dark"}


def test_one_attribute_of_many_elements_is_read(tm1, valued):
    of = tm1.elements.get_attribute_of_elements
    assert of(D, D, "Mub Shade") == {"Mub Red": "dark", "Mub Green": "pale", "Mub Blue": "dark", "Mub All": "mixed"}
    assert of(D, D, "Mub Weight") == {"Mub Red": 2.5, "Mub Green": 1, "Mub All": 40}
    assert of(D, D, "Mub Code", exclude_empty_cells=False) == {
        "Mub Red": "R1",
        "Mub Green": "G 2",
        "Mub Blue": "",
        "Mub Label": "LBL",
        "Mub All": "Everything",
    }
    assert of(D, D, "Mub Code", elements=["Mub Green", "Mub All"]) == {"Mub Green": "G 2", "Mub All": "Everything"}
    assert of(D, D, "Mub Shade", elements="{[Mubbleth].[Mubbleth].[Mub All].Children}") == {
        "Mub Red": "dark",
        "Mub Green": "pale",
        "Mub Blue": "dark",
    }


def test_an_element_is_found_by_its_alias(tm1, valued):
    assert tm1.elements.get(D, D, "R1").name == "Mub Red"
    assert tm1.elements.get(D, D, "Everything").name == "Mub All"
    assert tm1.elements.exists(D, D, "LBL")
    assert not tm1.elements.exists(D, D, "R2")
    # Whatever the case and spaces of the alias.
    assert tm1.elements.get_element_principal_name(D, D, "g2") == "Mub Green"
    assert tm1.elements.get_element_principal_name(D, D, "EVERY THING") == "Mub All"
    assert tm1.elements.get_parents(D, D, "R1") == ["Mub All"]
    # In a set, too.
    assert tm1.elements.execute_set_mdx_element_names("{[Mubbleth].[Mubbleth].[R1], [Mubbleth].[Mubbleth].[G 2]}") == [
        "Mub Red",
        "Mub Green",
    ]
    assert tm1.elements.execute_set_mdx_element_names("{[Mubbleth].[Mubbleth].[Everything].Children}") == [
        "Mub Red",
        "Mub Green",
        "Mub Blue",
    ]


def test_all_the_names_an_element_goes_by(tm1, valued):
    # (A query on the attribute cube: rows the elements, columns the alias attributes.)
    every = tm1.elements.get_all_element_identifiers(D, D)
    assert len(every) == 9
    for name in NAMES + ["R1", "G 2", "LBL", "Everything"]:
        assert name in every
    leaves = tm1.elements.get_all_leaf_element_identifiers(D, D)
    assert len(leaves) == 7
    for name in ["Mub Red", "Mub Green", "Mub Blue", "Mub Label", "R1", "G 2", "LBL"]:
        assert name in leaves
    assert "Everything" not in leaves
    some = tm1.elements.get_element_identifiers(D, D, ["Mub Red", "Mub Blue"])
    assert len(some) == 3
    for name in ["Mub Red", "R1", "Mub Blue"]:
        assert name in some


def test_an_alias_is_the_name_of_one_element_only(tm1, valued):
    # Neither another element's alias nor another element's name.
    for taken in ("R1", "r 1", "Mub Green"):
        with pytest.raises(TM1pyRestException) as refused:
            tm1.cells.write_value(taken, CUBE, ("Mub Blue", "Mub Code"))
        assert refused.value.status_code == 400, taken
    assert value(tm1, "Mub Blue", "Mub Code") == ""
    assert tm1.elements.get(D, D, "R1").name == "Mub Red"

    assert tm1.cells.write_value("B3", CUBE, ("Mub Blue", "Mub Code")).status_code == 204
    assert tm1.elements.get(D, D, "B3").name == "Mub Blue"
    # Given another alias, the element is no longer found by the old one.
    tm1.cells.write_value("B4", CUBE, ("Mub Blue", "Mub Code"))
    assert not tm1.elements.exists(D, D, "B3")
    assert tm1.elements.get(D, D, "b4").name == "Mub Blue"


def test_a_number_attribute_takes_no_text(tm1, valued):
    with pytest.raises(TM1pyRestException) as refused:
        tm1.cells.write_value("heavy", CUBE, ("Mub Blue", "Mub Weight"))
    assert refused.value.status_code == 400
    assert not value(tm1, "Mub Blue", "Mub Weight")
    assert value(tm1, "Mub Red", "Mub Weight") == 2.5


def test_elements_are_filtered_by_the_value_of_an_attribute(tm1, valued):
    by = tm1.elements.get_elements_filtered_by_attribute
    assert by(D, D, "Mub Shade", "dark") == ["Mub Red", "Mub Blue"]
    assert by(D, D, "Mub Shade", "mixed") == ["Mub All"]
    assert by(D, D, "Mub Shade", "striped") == []
    assert by(D, D, "Mub Code", "LBL") == ["Mub Label"]
    # (For a number TM1py's set compares with 1, whatever number is asked for.)
    assert by(D, D, "Mub Weight", 1) == ["Mub Green"]
    with pytest.raises(RuntimeError, match="does not exist"):
        by(D, D, "Mub Nothing", "dark")


def test_a_set_is_read_with_an_attribute_of_its_members(tm1, mubbleth):
    # An attribute whose name has no space.
    tm1.elements.create_element_attribute(D, D, ElementAttribute("Mubrank", "Numeric"))
    tm1.elements.create_element_attribute(D, D, ElementAttribute("Mubtone", "String"))
    tm1.cells.write_values(
        CUBE,
        {("Mub Red", "Mubrank"): 3, ("Mub Red", "Mubtone"): "warm", ("Mub Green", "Mubrank"): 7, ("Mub Green", "Mubtone"): "cool"},
    )

    members = tm1.elements.execute_set_mdx(
        "{[Mubbleth].[Mubbleth].[Mub Red], [Mubbleth].[Mubbleth].[Mub Green]}",
        member_properties=["Name", "Attributes/Mubrank", "Attributes/Mubtone"],
        parent_properties=None,
        element_properties=None,
    )
    assert members == [
        [{"Name": "Mub Red", "Attributes": {"Mubrank": 3, "Mubtone": "warm"}}],
        [{"Name": "Mub Green", "Attributes": {"Mubrank": 7, "Mubtone": "cool"}}],
    ]


@pytest.mark.xfail(
    strict=True,
    reason="server gap: TM1py takes the spaces out of an attribute's name in $select "
    "(ExecuteMDXSetExpression?$expand=Tuples($expand=Members($select=Name,Attributes/MubShade)), "
    "ElementService.py:1380-1397); the reference server answers under the attribute's own name "
    "({'Attributes': {'Previous Year': '1989'}} in TM1py's Tests/ElementService_test.py:1248-1257), "
    "this server with {'MubShade': null}",
)
def test_a_set_is_read_with_an_attribute_whose_name_has_a_space(tm1, valued):
    members = tm1.elements.execute_set_mdx(
        "{[Mubbleth].[Mubbleth].[Mub Red]}",
        member_properties=["Name", "Attributes/Mub Shade"],
        parent_properties=None,
        element_properties=None,
    )
    assert members == [[{"Name": "Mub Red", "Attributes": {"Mub Shade": "dark"}}]]


@pytest.mark.xfail(
    strict=True,
    reason="server gap: POST .../ElementAttributes with a list of attributes as its body "
    "(ElementService.add_element_attributes, ElementService.py:1628-1641) is answered 400, code 278, \"'Name' is required.\"",
)
def test_several_attributes_are_added_in_one_request(tm1, mubbleth):
    added = [ElementAttribute("Mub Shade", "String"), ElementAttribute("Mub Weight", "Numeric")]
    tm1.elements.add_element_attributes(D, D, added)
    assert [(a.name, a.attribute_type) for a in tm1.elements.get_element_attributes(D, D)] == [
        ("Mub Shade", "String"),
        ("Mub Weight", "Numeric"),
    ]
    tm1.hierarchies.add_element_attributes(D, D, [ElementAttribute("Mub Code", "Alias")])
    assert tm1.elements.get_element_attribute_names(D, D) == ["Mub Shade", "Mub Weight", "Mub Code"]


@pytest.mark.xfail(strict=True, reason=ATTRIBUTE_THROUGH_CONTROL_DIMENSION)
def test_an_attribute_is_deleted_with_its_values(tm1, valued):
    tm1.elements.delete_element_attribute(D, D, "Mub Shade")

    assert tm1.elements.get_element_attribute_names(D, D) == ["Mub Weight", "Mub Code"]
    assert "Mub Shade" not in tm1.elements.get(D, D, "Mub Red").element_attributes
    assert tm1.elements.get_element_names(CUBE, CUBE) == ["Mub Weight", "Mub Code"]
    # The others keep their values.
    assert value(tm1, "Mub Red", "Mub Weight") == 2.5
    assert tm1.elements.get(D, D, "R1").name == "Mub Red"
    # Made again, it is empty.
    tm1.elements.create_element_attribute(D, D, ElementAttribute("Mub Shade", "String"))
    assert value(tm1, "Mub Red", "Mub Shade") == ""


def test_deleting_an_attribute_that_is_not_there_is_no_error(tm1, valued):
    # (TM1py passes over the 404.)
    assert tm1.elements.delete_element_attribute(D, D, "Mub Nothing") is None
    assert tm1.elements.get_element_attribute_names(D, D) == ["Mub Shade", "Mub Weight", "Mub Code"]


def test_the_attributes_go_with_their_dimension(tm1, valued):
    tm1.dimensions.delete(D)
    assert not tm1.cubes.exists(CUBE)
    assert not tm1.dimensions.exists(CUBE)

    # Made again, the dimension has no attributes and no element answers to an old alias.
    tm1.dimensions.create(Dimension(D, [Hierarchy(D, D, elements=[Element(n, t) for n, t in ELEMENTS], edges=EDGES)]))
    assert tm1.elements.get_element_attributes(D, D) == []
    assert not tm1.elements.exists(D, D, "R1")


def test_a_deleted_element_takes_its_values_with_it(tm1, valued):
    tm1.elements.delete(D, D, "Mub Red")
    assert not tm1.elements.exists(D, D, "R1")
    tm1.elements.create(D, D, Element("Mub Red", "Numeric"))
    assert value(tm1, "Mub Red", "Mub Shade") == ""
    assert value(tm1, "Mub Red", "Mub Code") == ""
    assert not value(tm1, "Mub Red", "Mub Weight")
    # The alias is free again.
    assert tm1.cells.write_value("R1", CUBE, ("Mub Blue", "Mub Code")).status_code == 204
    assert tm1.elements.get(D, D, "R1").name == "Mub Blue"
