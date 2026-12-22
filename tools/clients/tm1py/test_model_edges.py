"""Edges: read back, added, removed, their weights, an element under two
parents, and what the weights make of the numbers in a cube.

The hierarchy all scenarios start from (dimension Dwizzle), and the numbers
written to the leaves of the cube Dwizzlecube (Dwizzle x Dwizmeasure):

    Dwiz Top                              54 = 1 * 6 + 3 * 16
        Dwiz Left   x 1                    6 = 10 - 4
            Dwiz A  x 1      10
            Dwiz B  x -1      4
        Dwiz Right  x 3                   16 = 0.5 * 4 + 2 * 7
            Dwiz B  x 0.5     4
            Dwiz C  x 2       7
"""

import pytest
from TM1py.Exceptions import TM1pyException, TM1pyRestException
from TM1py.Objects import Cube, Dimension, Element, Hierarchy

D = "Dwizzle"
MEASURES = "Dwizmeasure"
CUBE = "Dwizzlecube"

ELEMENTS = [
    ("Dwiz Top", "Consolidated"),
    ("Dwiz Left", "Consolidated"),
    ("Dwiz Right", "Consolidated"),
    ("Dwiz A", "Numeric"),
    ("Dwiz B", "Numeric"),
    ("Dwiz C", "Numeric"),
]
EDGES = {
    ("Dwiz Top", "Dwiz Left"): 1,
    ("Dwiz Top", "Dwiz Right"): 3,
    ("Dwiz Left", "Dwiz A"): 1,
    ("Dwiz Left", "Dwiz B"): -1,
    ("Dwiz Right", "Dwiz B"): 0.5,
    ("Dwiz Right", "Dwiz C"): 2,
}

ARRAY_OF_EDGES = (
    "server gap: POST .../Hierarchies('h')/Edges with a list of edges as its body (ElementService.add_edges, "
    "ElementService.py:1483-1489; the only way TM1py adds edges) is answered 400, code 278, \"'ParentName' is required.\""
)
EDGE_UNDER_ELEMENT = (
    "server gap: DELETE .../Elements('p')/Edges(ParentName='p',ComponentName='c') (ElementService.remove_edge, "
    "ElementService.py:1431-1441) is answered 400, code 278, 'Unsupported key for Edges.'"
)
EXPAND_TOO_DEEP = (
    "server gap: remove_edges_under_consolidation reads the members under the consolidation with $expand=Components(...) "
    "nested 99 deep (ElementService.py:1313-1319); answered 400, code 278, '$expand is nested too deeply.'"
)


def drop(tm1):
    if tm1.cubes.exists(CUBE):
        tm1.cubes.delete(CUBE)
    for name in (D, MEASURES):
        if tm1.dimensions.exists(name):
            tm1.dimensions.delete(name)


@pytest.fixture
def dwizzle(tm1):
    """The dimension and the cube above, new for the scenario and gone after it."""
    drop(tm1)
    tm1.dimensions.create(Dimension(D, [Hierarchy(D, D, elements=[Element(n, t) for n, t in ELEMENTS], edges=EDGES)]))
    tm1.dimensions.create(Dimension(MEASURES, [Hierarchy(MEASURES, MEASURES, elements=[Element("Dwiz Amount", "Numeric")])]))
    tm1.cubes.create(Cube(CUBE, [D, MEASURES]))
    tm1.cells.write_values(
        CUBE,
        {("Dwiz A", "Dwiz Amount"): 10, ("Dwiz B", "Dwiz Amount"): 4, ("Dwiz C", "Dwiz Amount"): 7},
    )
    yield D
    drop(tm1)


def amount(tm1, element):
    return tm1.cells.get_value(CUBE, f"{element},Dwiz Amount")


def edges(tm1):
    return tm1.elements.get_edges(D, D)


def test_the_edges_are_read_back_with_their_weights(tm1, dwizzle):
    assert edges(tm1) == EDGES
    assert dict(tm1.hierarchies.get(D, D).edges.items()) == EDGES
    assert edges(tm1)[("Dwiz Right", "Dwiz B")] == 0.5
    assert edges(tm1)[("Dwiz Left", "Dwiz B")] == -1


def test_an_element_under_two_parents(tm1, dwizzle):
    assert tm1.elements.get_parents(D, D, "Dwiz B") == ["Dwiz Left", "Dwiz Right"]
    assert tm1.elements.get_parents_of_all_elements(D, D) == {
        "Dwiz Top": [],
        "Dwiz Left": ["Dwiz Top"],
        "Dwiz Right": ["Dwiz Top"],
        "Dwiz A": ["Dwiz Left"],
        "Dwiz B": ["Dwiz Left", "Dwiz Right"],
        "Dwiz C": ["Dwiz Right"],
    }
    # Six elements; seven members, Dwiz B once under each of its parents.
    assert tm1.hierarchies.get_hierarchy_summary(D, D) == {
        "Elements": 6,
        "Edges": 6,
        "ElementAttributes": 0,
        "Members": 7,
        "Levels": 3,
    }
    hierarchy = tm1.hierarchies.get(D, D)
    assert sorted(e.name for e in hierarchy.get_ancestors("Dwiz B")) == ["Dwiz Left", "Dwiz Right"]
    assert sorted(e.name for e in hierarchy.get_ancestors("Dwiz B", recursive=True)) == [
        "Dwiz Left",
        "Dwiz Right",
        "Dwiz Top",
    ]


def test_the_weights_make_the_consolidated_numbers(tm1, dwizzle):
    assert amount(tm1, "Dwiz A") == 10
    assert amount(tm1, "Dwiz Left") == 6
    assert amount(tm1, "Dwiz Right") == 16
    assert amount(tm1, "Dwiz Top") == 54


def test_a_weight_is_changed_by_writing_the_hierarchy_back(tm1, dwizzle):
    hierarchy = tm1.hierarchies.get(D, D)
    hierarchy.update_edge("Dwiz Left", "Dwiz B", 2)
    tm1.hierarchies.update(hierarchy)

    assert edges(tm1) == {**EDGES, ("Dwiz Left", "Dwiz B"): 2}
    # Left = 10 + 2 * 4; Top = 18 + 3 * 16.
    assert amount(tm1, "Dwiz Left") == 18
    assert amount(tm1, "Dwiz Right") == 16
    assert amount(tm1, "Dwiz Top") == 66


@pytest.mark.xfail(strict=True, reason=ARRAY_OF_EDGES)
def test_edges_are_added(tm1, dwizzle):
    tm1.elements.add_edges(D, D, {("Dwiz Left", "Dwiz C"): 1, ("Dwiz Top", "Dwiz A"): 0.25})

    assert edges(tm1) == {**EDGES, ("Dwiz Left", "Dwiz C"): 1, ("Dwiz Top", "Dwiz A"): 0.25}
    assert tm1.elements.get_parents(D, D, "Dwiz A") == ["Dwiz Left", "Dwiz Top"]
    # Left = 10 - 4 + 7; Top = 13 + 3 * 16 + 0.25 * 10.
    assert amount(tm1, "Dwiz Left") == 13
    assert amount(tm1, "Dwiz Top") == 63.5

    # An edge that is there already is not added again, nor its weight changed.
    with pytest.raises(TM1pyRestException) as refused:
        tm1.elements.add_edges(D, D, {("Dwiz Left", "Dwiz A"): 9})
    assert refused.value.status_code == 400
    assert edges(tm1)[("Dwiz Left", "Dwiz A")] == 1


@pytest.mark.xfail(strict=True, reason=ARRAY_OF_EDGES)
def test_edges_are_added_through_the_hierarchy_service(tm1, dwizzle):
    # (No hierarchy named: the one of the dimension's name.)
    tm1.hierarchies.add_edges(D, edges={("Dwiz Left", "Dwiz C"): 4})
    assert edges(tm1) == {**EDGES, ("Dwiz Left", "Dwiz C"): 4}
    # Left = 10 - 4 + 4 * 7.
    assert amount(tm1, "Dwiz Left") == 34


@pytest.mark.xfail(strict=True, reason=EDGE_UNDER_ELEMENT)
def test_an_edge_is_removed(tm1, dwizzle):
    assert tm1.elements.remove_edge(D, D, "Dwiz Top", "Dwiz Right").status_code == 204

    remaining = dict(EDGES)
    del remaining[("Dwiz Top", "Dwiz Right")]
    assert edges(tm1) == remaining
    assert tm1.elements.get_parents(D, D, "Dwiz Right") == []
    # Both elements are still there, the parent still a consolidation.
    assert tm1.elements.get_number_of_elements(D, D) == 6
    assert tm1.elements.get(D, D, "Dwiz Top").element_type == Element.Types.CONSOLIDATED
    assert amount(tm1, "Dwiz Top") == 6
    assert amount(tm1, "Dwiz Right") == 16

    # Whatever the case and spaces of the names.
    assert tm1.elements.remove_edge(D, D, "DWIZLEFT", "dwiz b").status_code == 204
    assert amount(tm1, "Dwiz Left") == 10

    with pytest.raises(TM1pyRestException) as missing:
        tm1.elements.remove_edge(D, D, "Dwiz Top", "Dwiz Right")
    assert missing.value.status_code == 404


def test_several_edges_are_deleted_at_once(tm1, dwizzle):
    # (Read the hierarchy, take them out, write it back.)
    tm1.elements.delete_edges(D, D, [("Dwiz Right", "Dwiz B"), ("Dwiz Left", "Dwiz A")])

    assert edges(tm1) == {
        ("Dwiz Top", "Dwiz Left"): 1,
        ("Dwiz Top", "Dwiz Right"): 3,
        ("Dwiz Left", "Dwiz B"): -1,
        ("Dwiz Right", "Dwiz C"): 2,
    }
    assert tm1.elements.get_number_of_elements(D, D) == 6
    # Left = -4; Right = 2 * 7; Top = -4 + 3 * 14.
    assert amount(tm1, "Dwiz Left") == -4
    assert amount(tm1, "Dwiz Right") == 14
    assert amount(tm1, "Dwiz Top") == 38

    # An edge that is not there is passed over, or an error when asked for.
    tm1.elements.delete_edges(D, D, [("Dwiz Left", "Dwiz C")])
    assert len(edges(tm1)) == 4
    with pytest.raises(TM1pyException, match="does not exist"):
        tm1.elements.delete_edges(D, D, [("Dwiz Left", "Dwiz C")], skip_invalid_edges=False)


def test_all_edges_are_removed(tm1, dwizzle):
    assert tm1.hierarchies.remove_all_edges(D).status_code == 200

    assert edges(tm1) == {}
    # The elements stay, the consolidations as consolidations with nothing under them.
    assert dict(tm1.elements.get_element_types(D, D).items()) == dict(ELEMENTS)
    summary = tm1.hierarchies.get_hierarchy_summary(D, D)
    assert (summary["Elements"], summary["Edges"], summary["Members"]) == (6, 0, 6)
    assert tm1.elements.get_parents_of_all_elements(D, D) == {name: [] for name, _ in ELEMENTS}
    assert amount(tm1, "Dwiz A") == 10
    assert not amount(tm1, "Dwiz Top")


@pytest.mark.xfail(strict=True, reason=EXPAND_TOO_DEEP)
def test_the_edges_under_a_consolidation_are_removed(tm1, dwizzle):
    tm1.hierarchies.remove_edges_under_consolidation(D, D, "DWIZLEFT")
    # Those between Dwiz Left and what lies under it; Dwiz B stays under Dwiz Right.
    assert edges(tm1) == {
        ("Dwiz Top", "Dwiz Left"): 1,
        ("Dwiz Top", "Dwiz Right"): 3,
        ("Dwiz Right", "Dwiz B"): 0.5,
        ("Dwiz Right", "Dwiz C"): 2,
    }
    assert amount(tm1, "Dwiz Top") == 48


def test_an_edge_that_would_close_a_circle_is_refused(tm1, dwizzle):
    hierarchy = tm1.hierarchies.get(D, D)
    hierarchy.add_edge("Dwiz Left", "Dwiz Top", 1)
    with pytest.raises(TM1pyRestException) as refused:
        tm1.hierarchies.update(hierarchy)
    assert refused.value.status_code == 400
    assert edges(tm1) == EDGES
    assert amount(tm1, "Dwiz Top") == 54


def test_an_edge_to_an_element_that_is_not_there_is_refused(tm1, dwizzle):
    hierarchy = tm1.hierarchies.get(D, D)
    hierarchy.add_edge("Dwiz Left", "Dwiz Nowhere", 1)
    with pytest.raises(TM1pyRestException) as refused:
        tm1.hierarchies.update(hierarchy)
    assert refused.value.status_code == 400
    assert edges(tm1) == EDGES
    assert tm1.elements.get_number_of_elements(D, D) == 6
