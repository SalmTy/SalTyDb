"""Hierarchies: read as a whole and in numbers, alternate hierarchies and the
hierarchy of all leaves, written back changed, the default member, deleted.

The hierarchy all scenarios start from (dimension Kradnor, in this order):

    Krad Top                 (consolidated)
        Krad Mid     x 1     (consolidated)
            Krad One x 1
            Krad Two x 1
        Krad Three   x 1
    Krad Tag                 (string, no parent)
"""

import pytest
from TM1py.Exceptions import TM1pyRestException
from TM1py.Objects import Dimension, Element, ElementAttribute, Hierarchy

D = "Kradnor"
ALT = "Krad By Size"

ELEMENTS = [
    ("Krad Top", "Consolidated"),
    ("Krad Mid", "Consolidated"),
    ("Krad One", "Numeric"),
    ("Krad Two", "Numeric"),
    ("Krad Three", "Numeric"),
    ("Krad Tag", "String"),
]
EDGES = {
    ("Krad Top", "Krad Mid"): 1,
    ("Krad Top", "Krad Three"): 1,
    ("Krad Mid", "Krad One"): 1,
    ("Krad Mid", "Krad Two"): 1,
}

ATTRIBUTE_THROUGH_CONTROL_DIMENSION = (
    "server gap: TM1py deletes an attribute as an element of the control dimension, "
    "DELETE Dimensions('}ElementAttributes_d')/Hierarchies('}ElementAttributes_d')/Elements('a') "
    "(ElementService.delete_element_attribute, ElementService.py:1205-1227; so does every update of a hierarchy "
    "or dimension whose object lacks an attribute the server has); answered 400, code 278, "
    "'Attribute control dimensions are maintained automatically.'"
)
CODE_A_CHARACTER_A_LINE = (
    "server gap, or a quirk of the reference server (NOT ESTABLISHED which): update_default_member gives "
    "execute_ti_code a string where it takes a list of lines (HierarchyService.py:377-379), so the process's "
    "prolog has one character on each line ('R\\r\\ne\\r\\nf...'); answered 400, code 278, ProcessAborted, "
    "'Invalid function name \"R\"'. TM1py does the same in SecurityService.security_refresh, CubeService.py:457 and "
    "ServerService.py:247,255, so the reference server evidently reads such code"
)


def shape(hierarchy):
    return [(element.name, str(element.element_type)) for element in hierarchy]


def by_size():
    """A second hierarchy over two of the leaves, with an attribute."""
    return Hierarchy(
        ALT,
        D,
        elements=[
            Element("Krad One", "Numeric"),
            Element("Krad Two", "Numeric"),
            Element("Krad Small", "Consolidated"),
            Element("Krad Big", "Consolidated"),
        ],
        edges={("Krad Small", "Krad One"): 1, ("Krad Big", "Krad Two"): 1},
        element_attributes=[ElementAttribute("Krad Colour", "String")],
    )


@pytest.fixture
def kradnor(tm1):
    """The dimension above, new for the scenario and gone after it."""
    if tm1.dimensions.exists(D):
        tm1.dimensions.delete(D)
    tm1.dimensions.create(Dimension(D, [Hierarchy(D, D, elements=[Element(n, t) for n, t in ELEMENTS], edges=EDGES)]))
    yield D
    if tm1.dimensions.exists(D):
        tm1.dimensions.delete(D)


def test_a_hierarchy_is_read_as_a_whole(tm1, kradnor):
    hierarchy = tm1.hierarchies.get(D, D)
    assert hierarchy.name == D
    assert hierarchy.dimension_name == D
    assert shape(hierarchy) == ELEMENTS
    assert len(hierarchy) == 6
    assert dict(hierarchy.edges.items()) == EDGES
    assert hierarchy.element_attributes == []
    assert hierarchy.subsets == []
    assert hierarchy.default_member == "Krad Top"
    assert "KRADMID" in hierarchy
    assert sorted(e.name for e in hierarchy.get_descendants("Krad Top", recursive=True, leaves_only=True)) == [
        "Krad One",
        "Krad Three",
        "Krad Two",
    ]


def test_a_hierarchy_in_numbers(tm1, kradnor):
    assert tm1.hierarchies.get_hierarchy_summary(D, D) == {
        "Elements": 6,
        "Edges": 4,
        "ElementAttributes": 0,
        "Members": 6,
        "Levels": 3,
    }


def test_whether_a_hierarchy_is_there(tm1, kradnor):
    assert tm1.hierarchies.exists(D, D)
    assert tm1.hierarchies.exists(D, "KRADNOR")
    assert not tm1.hierarchies.exists(D, ALT)
    assert not tm1.hierarchies.exists(D, "Leaves")
    # A dimension that is not there has no hierarchy.
    assert not tm1.hierarchies.exists("Krad No Dimension", "Krad No Dimension")
    assert tm1.hierarchies.get_all_names(D) == [D]
    with pytest.raises(TM1pyRestException) as missing:
        tm1.hierarchies.get(D, ALT)
    assert missing.value.status_code == 404
    with pytest.raises(TM1pyRestException) as missing:
        tm1.hierarchies.get_all_names("Krad No Dimension")
    assert missing.value.status_code == 404


def test_an_alternate_hierarchy_is_made(tm1, kradnor):
    assert tm1.hierarchies.create(by_size()).status_code == 201

    # The hierarchy of all leaves comes with the first alternate one.
    assert tm1.hierarchies.get_all_names(D) == [D, ALT, "Leaves"]
    assert tm1.hierarchies.exists(D, ALT)
    assert tm1.hierarchies.exists(D, "Leaves")
    got = tm1.hierarchies.get(D, ALT)
    assert got.name == ALT
    assert got.dimension_name == D
    assert shape(got) == [
        ("Krad One", "Numeric"),
        ("Krad Two", "Numeric"),
        ("Krad Small", "Consolidated"),
        ("Krad Big", "Consolidated"),
    ]
    assert dict(got.edges.items()) == {("Krad Small", "Krad One"): 1, ("Krad Big", "Krad Two"): 1}
    assert [e.unique_name for e in got] == [
        "[Kradnor].[Krad By Size].[Krad One]",
        "[Kradnor].[Krad By Size].[Krad Two]",
        "[Kradnor].[Krad By Size].[Krad Small]",
        "[Kradnor].[Krad By Size].[Krad Big]",
    ]
    assert tm1.hierarchies.get_hierarchy_summary(D, ALT) == {
        "Elements": 4,
        "Edges": 2,
        "ElementAttributes": 1,
        "Members": 4,
        "Levels": 2,
    }
    assert tm1.elements.get_number_of_elements(D, ALT) == 4
    assert tm1.elements.get_consolidated_element_names(D, ALT) == ["Krad Small", "Krad Big"]
    assert tm1.elements.get_parents(D, ALT, "Krad One") == ["Krad Small"]
    # The first hierarchy is as it was.
    assert shape(tm1.hierarchies.get(D, D)) == ELEMENTS
    assert tm1.elements.get_parents(D, D, "Krad One") == ["Krad Mid"]


def test_the_attributes_of_a_dimension_are_those_of_all_its_hierarchies(tm1, kradnor):
    tm1.hierarchies.create(by_size())
    for hierarchy in (ALT, D, "Leaves"):
        attributes = tm1.elements.get_element_attributes(D, hierarchy)
        assert [(a.name, a.attribute_type) for a in attributes] == [("Krad Colour", "String")], hierarchy


def test_the_hierarchy_of_all_leaves(tm1, kradnor):
    tm1.hierarchies.create(by_size())
    leaves = tm1.hierarchies.get(D, "Leaves")
    assert leaves.name == "Leaves"
    assert shape(leaves) == [
        ("Krad One", "Numeric"),
        ("Krad Two", "Numeric"),
        ("Krad Three", "Numeric"),
        ("Krad Tag", "String"),
    ]
    assert dict(leaves.edges.items()) == {}
    assert tm1.elements.get_number_of_consolidated_elements(D, "Leaves") == 0
    assert tm1.elements.get_levels_count(D, "Leaves") == 1

    # A leaf made in a hierarchy is a leaf of the dimension.
    tm1.elements.create(D, ALT, Element("Krad Four", "Numeric"))
    assert tm1.elements.get_element_names(D, "Leaves") == [
        "Krad One",
        "Krad Two",
        "Krad Three",
        "Krad Tag",
        "Krad Four",
    ]
    assert not tm1.elements.exists(D, D, "Krad Four")


def test_an_alternate_hierarchy_is_deleted(tm1, kradnor):
    tm1.hierarchies.create(by_size())
    assert tm1.hierarchies.delete(D, ALT).status_code == 204

    assert not tm1.hierarchies.exists(D, ALT)
    # The hierarchy of all leaves stays.
    assert tm1.hierarchies.get_all_names(D) == [D, "Leaves"]
    with pytest.raises(TM1pyRestException) as missing:
        tm1.hierarchies.delete(D, ALT)
    assert missing.value.status_code == 404
    # Neither the hierarchy of the dimension's name nor that of the leaves can go.
    for name in (D, "Leaves"):
        with pytest.raises(TM1pyRestException) as refused:
            tm1.hierarchies.delete(D, name)
        assert refused.value.status_code == 400, name
    assert tm1.hierarchies.get_all_names(D) == [D, "Leaves"]
    assert shape(tm1.hierarchies.get(D, D)) == ELEMENTS


def test_a_hierarchy_is_written_back_changed(tm1, kradnor):
    hierarchy = tm1.hierarchies.get(D, D)
    hierarchy.add_element("Krad Four", "Numeric")
    hierarchy.add_edge("Krad Mid", "Krad Four", 2)
    hierarchy.update_edge("Krad Top", "Krad Three", -1)
    hierarchy.remove_element("Krad Two")
    hierarchy.add_element_attribute("Krad Colour", "String")
    responses = tm1.hierarchies.update(hierarchy)
    assert responses[0].status_code == 200

    got = tm1.hierarchies.get(D, D)
    assert shape(got) == [
        ("Krad Top", "Consolidated"),
        ("Krad Mid", "Consolidated"),
        ("Krad One", "Numeric"),
        ("Krad Three", "Numeric"),
        ("Krad Tag", "String"),
        ("Krad Four", "Numeric"),
    ]
    assert dict(got.edges.items()) == {
        ("Krad Top", "Krad Mid"): 1,
        ("Krad Top", "Krad Three"): -1,
        ("Krad Mid", "Krad One"): 1,
        ("Krad Mid", "Krad Four"): 2,
    }
    assert [(a.name, a.attribute_type) for a in got.element_attributes] == [("Krad Colour", "String")]
    assert not tm1.elements.exists(D, D, "Krad Two")


def test_a_hierarchy_is_emptied(tm1, kradnor):
    hierarchy = tm1.hierarchies.get(D, D)
    hierarchy.remove_all_elements()
    tm1.hierarchies.update(hierarchy)

    assert tm1.elements.get_number_of_elements(D, D) == 0
    assert tm1.elements.get_element_names(D, D) == []
    assert tm1.elements.get_edges(D, D) == {}
    assert tm1.hierarchies.exists(D, D)


def test_writing_a_hierarchy_back_keeps_the_attributes_when_asked_to(tm1, kradnor):
    tm1.elements.create_element_attribute(D, D, ElementAttribute("Krad Colour", "String"))
    hierarchy = tm1.hierarchies.get(D, D)
    hierarchy.remove_element_attribute("Krad Colour")
    hierarchy.add_element_attribute("Krad Length", "Numeric")

    tm1.hierarchies.update(hierarchy, keep_existing_attributes=True)

    assert tm1.elements.get_element_attribute_names(D, D) == ["Krad Colour", "Krad Length"]


@pytest.mark.xfail(strict=True, reason=ATTRIBUTE_THROUGH_CONTROL_DIMENSION)
def test_writing_a_hierarchy_back_drops_the_attributes_it_does_not_have(tm1, kradnor):
    tm1.elements.create_element_attribute(D, D, ElementAttribute("Krad Colour", "String"))
    tm1.elements.create_element_attribute(D, D, ElementAttribute("Krad Length", "Numeric"))
    hierarchy = tm1.hierarchies.get(D, D)
    hierarchy.remove_element_attribute("Krad Colour")
    hierarchy.add_element_attribute("Krad Width", "Numeric")

    tm1.hierarchies.update(hierarchy)

    assert tm1.elements.get_element_attribute_names(D, D) == ["Krad Length", "Krad Width"]


@pytest.mark.xfail(strict=True, reason=ATTRIBUTE_THROUGH_CONTROL_DIMENSION)
def test_writing_a_hierarchy_back_changes_the_type_of_an_attribute(tm1, kradnor):
    tm1.elements.create_element_attribute(D, D, ElementAttribute("Krad Colour", "String"))
    hierarchy = tm1.hierarchies.get(D, D)
    hierarchy.remove_element_attribute("Krad Colour")
    hierarchy.add_element_attribute("Krad Colour", "Alias")

    tm1.hierarchies.update(hierarchy)

    assert [(a.name, a.attribute_type) for a in tm1.elements.get_element_attributes(D, D)] == [("Krad Colour", "Alias")]


def test_update_or_create_makes_then_changes_a_hierarchy(tm1, kradnor):
    tm1.hierarchies.update_or_create(by_size())
    assert tm1.hierarchies.get_all_names(D) == [D, ALT, "Leaves"]
    assert tm1.elements.get_edges(D, ALT) == {("Krad Small", "Krad One"): 1, ("Krad Big", "Krad Two"): 1}

    changed = by_size()
    changed.remove_element("Krad Big")
    changed.add_edge("Krad Small", "Krad Two", 3)
    tm1.hierarchies.update_or_create(changed)
    assert tm1.elements.get_element_names(D, ALT) == ["Krad One", "Krad Two", "Krad Small"]
    assert tm1.elements.get_edges(D, ALT) == {("Krad Small", "Krad One"): 1, ("Krad Small", "Krad Two"): 3}
    assert tm1.hierarchies.get_all_names(D) == [D, ALT, "Leaves"]


def test_whether_a_hierarchy_is_balanced(tm1, kradnor):
    # Krad Three lies one step under the top, Krad One two.
    assert tm1.hierarchies.is_balanced(D, D) is False
    tm1.hierarchies.create(by_size())
    assert tm1.hierarchies.is_balanced(D, ALT) is True
    # Without edges every element is a root and a leaf.
    tm1.hierarchies.remove_all_edges(D, D)
    assert tm1.hierarchies.is_balanced(D, D) is True


def test_the_default_member_is_the_first_root(tm1, kradnor):
    assert tm1.hierarchies.get_default_member(D, D) == "Krad Top"
    assert tm1.hierarchies.get_default_member(D) == "Krad Top"
    tm1.hierarchies.create(by_size())
    assert tm1.hierarchies.get_default_member(D, ALT) == "Krad Small"
    assert tm1.hierarchies.get_default_member(D, "Leaves") == "Krad One"
    assert tm1.hierarchies.get(D, ALT).default_member == "Krad Small"


def test_the_default_member_is_set_in_the_properties_cube(tm1, kradnor):
    # What update_default_member does, with the process's code given as lines.
    tm1.cells.write_values(
        "}HierarchyProperties",
        {(D, "hierarchy0", "defaultMember"): "Krad Mid"},
        dimensions=("}Dimensions", "}Hierarchies", "}HierarchyProperties"),
    )
    tm1.processes.execute_ti_code(lines_prolog=["RefreshMdxHierarchy('Kradnor');"])

    assert tm1.hierarchies.get_default_member(D, D) == "Krad Mid"
    assert tm1.hierarchies.get(D, D).default_member == "Krad Mid"


@pytest.mark.xfail(strict=True, reason=CODE_A_CHARACTER_A_LINE)
def test_the_default_member_is_set(tm1, kradnor):
    tm1.hierarchies.update_default_member(D, D, "Krad Mid")
    assert tm1.hierarchies.get_default_member(D, D) == "Krad Mid"
    # A name that is no member leaves it as it is.
    tm1.hierarchies.update_default_member(D, D, "Krad Nobody")
    assert tm1.hierarchies.get_default_member(D, D) == "Krad Mid"
