"""Dimensions: made, read back, listed, counted, changed, deleted.

Every scenario makes its own objects (invented names) and takes them away
again, also when it fails.
"""

import pytest
from TM1py.Exceptions import TM1pyRestException
from TM1py.Objects import Cube, Dimension, Element, ElementAttribute, Hierarchy


@pytest.fixture
def made(tm1):
    """What a scenario makes, as ("cube" | "dimension", name): gone afterwards."""
    things = []
    yield things
    for kind, name in reversed(things):
        service = tm1.cubes if kind == "cube" else tm1.dimensions
        if service.exists(name):
            service.delete(name)


def grove(name):
    """Two numeric leaves, a string and a consolidation of the two leaves."""
    return Dimension(
        name,
        [
            Hierarchy(
                name,
                name,
                elements=[
                    Element("Trun Alder", "Numeric"),
                    Element("Trun Birch", "Numeric"),
                    Element("Trun Note", "String"),
                    Element("Trun Grove", "Consolidated"),
                ],
                edges={("Trun Grove", "Trun Alder"): 1, ("Trun Grove", "Trun Birch"): 3},
            )
        ],
    )


def shape(hierarchy):
    """The elements of a hierarchy as (name, type) in order."""
    return [(element.name, str(element.element_type)) for element in hierarchy]


def test_a_dimension_is_made_and_read_back(tm1, made):
    name = "Trundlewick"
    made.append(("dimension", name))
    assert not tm1.dimensions.exists(name)

    assert tm1.dimensions.create(grove(name)).status_code == 201

    assert tm1.dimensions.exists(name)
    got = tm1.dimensions.get(name)
    assert got.name == name
    assert got.hierarchy_names == [name]
    hierarchy = got.default_hierarchy
    assert hierarchy.name == name
    assert hierarchy.dimension_name == name
    assert shape(hierarchy) == [
        ("Trun Alder", "Numeric"),
        ("Trun Birch", "Numeric"),
        ("Trun Note", "String"),
        ("Trun Grove", "Consolidated"),
    ]
    assert [element.index for element in hierarchy] == [1, 2, 3, 4]
    assert [element.unique_name for element in hierarchy] == [
        "[Trundlewick].[Trundlewick].[Trun Alder]",
        "[Trundlewick].[Trundlewick].[Trun Birch]",
        "[Trundlewick].[Trundlewick].[Trun Note]",
        "[Trundlewick].[Trundlewick].[Trun Grove]",
    ]
    assert dict(hierarchy.edges.items()) == {("Trun Grove", "Trun Alder"): 1, ("Trun Grove", "Trun Birch"): 3}
    assert hierarchy.element_attributes == []
    assert hierarchy.subsets == []


def test_a_dimension_is_listed_and_counted_with_its_attribute_dimension(tm1, made):
    name = "Snorbit Lane"
    control = "}ElementAttributes_" + name
    made.append(("dimension", name))
    every = tm1.dimensions.get_number_of_dimensions()
    assert every == len(tm1.dimensions.get_all_names())
    model = len(tm1.dimensions.get_all_names(skip_control_dims=True))

    dimension = grove(name)
    dimension.default_hierarchy.add_element_attribute("Trun Colour", "String")
    tm1.dimensions.create(dimension)

    # The dimension itself and the control dimension of its attributes.
    assert tm1.dimensions.get_number_of_dimensions() == every + 2
    names = tm1.dimensions.get_all_names()
    assert len(names) == every + 2
    assert name in names
    assert control in names
    model_names = tm1.dimensions.get_all_names(skip_control_dims=True)
    assert len(model_names) == model + 1
    assert name in model_names
    assert control not in model_names
    assert not [n for n in model_names if n.startswith("}")]


@pytest.mark.xfail(
    strict=True,
    reason="server gap: GET ModelDimensions()?$select=Name&$top=0&$count (a $count without a value, as "
    "DimensionService.get_number_of_dimensions sends it) is answered 400, code 278, '$count must be true or false.'",
)
def test_the_dimensions_that_are_not_control_dimensions_are_counted(tm1, made):
    name = "Snorbit Lane"
    made.append(("dimension", name))
    model = tm1.dimensions.get_number_of_dimensions(skip_control_dims=True)
    assert model == len(tm1.dimensions.get_all_names(skip_control_dims=True))

    dimension = grove(name)
    dimension.default_hierarchy.add_element_attribute("Trun Colour", "String")
    tm1.dimensions.create(dimension)

    assert tm1.dimensions.get_number_of_dimensions(skip_control_dims=True) == model + 1


def test_a_dimension_is_found_whatever_the_case_and_spaces_of_its_name(tm1, made):
    name = "Snorbit Lane"
    made.append(("dimension", name))
    tm1.dimensions.create(grove(name))

    assert tm1.dimensions.exists("SNORBITLANE")
    assert tm1.dimensions.exists("s n o r b i t lane")
    # The answer has the name as it was made.
    assert tm1.dimensions.get("snorbitlane").name == name
    assert tm1.dimensions.hierarchies.get_all_names("SNORBIT LANE") == [name]


def test_making_a_dimension_twice_is_refused_and_changes_nothing(tm1, made):
    name = "Trundlewick"
    made.append(("dimension", name))
    tm1.dimensions.create(grove(name))

    other = Dimension(name, [Hierarchy(name, name, elements=[Element("Trun Other", "Numeric")])])
    with pytest.raises(RuntimeError, match="already exists"):
        tm1.dimensions.create(other)
    # The server refuses it too, asked directly.
    with pytest.raises(TM1pyRestException) as refused:
        tm1.connection.POST("/Dimensions", other.body)
    assert 400 <= refused.value.status_code < 500

    assert tm1.elements.get_element_names(name, name) == ["Trun Alder", "Trun Birch", "Trun Note", "Trun Grove"]


def test_a_dimension_is_deleted_with_its_attribute_dimension(tm1, made):
    name = "Trundlewick"
    control = "}ElementAttributes_" + name
    made.append(("dimension", name))
    dimension = grove(name)
    dimension.default_hierarchy.add_element_attribute("Trun Colour", "String")
    tm1.dimensions.create(dimension)
    assert tm1.dimensions.exists(control)
    assert tm1.cubes.exists(control)

    assert tm1.dimensions.delete(name).status_code == 204

    assert not tm1.dimensions.exists(name)
    assert not tm1.dimensions.exists(control)
    assert not tm1.cubes.exists(control)
    assert name not in tm1.dimensions.get_all_names()
    with pytest.raises(TM1pyRestException) as missing:
        tm1.dimensions.get(name)
    assert missing.value.status_code == 404
    with pytest.raises(TM1pyRestException) as missing:
        tm1.dimensions.delete(name)
    assert missing.value.status_code == 404


def test_a_dimension_a_cube_uses_is_not_deleted(tm1, made):
    first, second, cube = "Trundlewick", "Snorbit Lane", "Trundlecube"
    made.extend([("dimension", first), ("dimension", second), ("cube", cube)])
    tm1.dimensions.create(grove(first))
    tm1.dimensions.create(grove(second))
    tm1.cubes.create(Cube(cube, [first, second]))

    with pytest.raises(TM1pyRestException) as refused:
        tm1.dimensions.delete(first)
    assert refused.value.status_code == 400
    assert tm1.dimensions.exists(first)
    assert tm1.cubes.get_dimension_names(cube) == [first, second]

    tm1.cubes.delete(cube)
    assert tm1.dimensions.delete(first).status_code == 204


def test_a_dimension_is_changed_as_a_whole(tm1, made):
    name = "Trundlewick"
    made.append(("dimension", name))
    tm1.dimensions.create(grove(name))

    # An element, an edge, an attribute and a second hierarchy, in one update.
    dimension = tm1.dimensions.get(name)
    hierarchy = dimension.default_hierarchy
    hierarchy.add_element("Trun Cedar", "Numeric")
    hierarchy.add_edge("Trun Grove", "Trun Cedar", 2)
    hierarchy.add_element_attribute("Trun Height", "Numeric")
    dimension.add_hierarchy(
        Hierarchy(
            "Trun By Age",
            name,
            elements=[Element("Trun Alder", "Numeric"), Element("Trun Old", "Consolidated")],
            edges={("Trun Old", "Trun Alder"): 1},
        )
    )
    tm1.dimensions.update(dimension)

    got = tm1.dimensions.get(name)
    # (The hierarchy of all leaves is there from the first alternate one on.)
    assert got.hierarchy_names == [name, "Trun By Age", "Leaves"]
    assert shape(got.get_hierarchy(name)) == [
        ("Trun Alder", "Numeric"),
        ("Trun Birch", "Numeric"),
        ("Trun Note", "String"),
        ("Trun Grove", "Consolidated"),
        ("Trun Cedar", "Numeric"),
    ]
    assert dict(got.get_hierarchy(name).edges.items()) == {
        ("Trun Grove", "Trun Alder"): 1,
        ("Trun Grove", "Trun Birch"): 3,
        ("Trun Grove", "Trun Cedar"): 2,
    }
    assert [(a.name, a.attribute_type) for a in got.get_hierarchy(name).element_attributes] == [
        ("Trun Height", "Numeric")
    ]
    assert shape(got.get_hierarchy("Trun By Age")) == [("Trun Alder", "Numeric"), ("Trun Old", "Consolidated")]
    assert dict(got.get_hierarchy("Trun By Age").edges.items()) == {("Trun Old", "Trun Alder"): 1}
    assert sorted(shape(got.get_hierarchy("Leaves"))) == [
        ("Trun Alder", "Numeric"),
        ("Trun Birch", "Numeric"),
        ("Trun Cedar", "Numeric"),
        ("Trun Note", "String"),
    ]

    # Taken out of the object, the alternate hierarchy goes with the next update.
    got.remove_hierarchy("Trun By Age")
    tm1.dimensions.update(got)
    assert tm1.dimensions.get(name).hierarchy_names == [name, "Leaves"]
    assert tm1.dimensions.hierarchies.get_all_names(name) == [name, "Leaves"]


def test_update_or_create_makes_then_changes(tm1, made):
    name = "Trundlewick"
    made.append(("dimension", name))

    tm1.dimensions.update_or_create(grove(name))
    assert tm1.elements.get_element_names(name, name) == ["Trun Alder", "Trun Birch", "Trun Note", "Trun Grove"]

    smaller = Dimension(
        name,
        [
            Hierarchy(
                name,
                name,
                elements=[Element("Trun Birch", "Numeric"), Element("Trun Grove", "Consolidated")],
                edges={("Trun Grove", "Trun Birch"): 5},
            )
        ],
    )
    tm1.dimensions.update_or_create(smaller)
    assert tm1.elements.get_element_names(name, name) == ["Trun Birch", "Trun Grove"]
    assert tm1.elements.get_edges(name, name) == {("Trun Grove", "Trun Birch"): 5}


def test_whether_a_dimension_has_alternate_hierarchies(tm1, made):
    name = "Trundlewick"
    made.append(("dimension", name))
    tm1.dimensions.create(grove(name))
    assert tm1.dimensions.uses_alternate_hierarchies(name) is False

    tm1.hierarchies.create(Hierarchy("Trun By Age", name, elements=[Element("Trun Alder", "Numeric")]))
    assert tm1.dimensions.uses_alternate_hierarchies(name) is True


def test_a_set_is_asked_of_a_dimension_the_old_way(tm1, made):
    # (DimensionService.execute_mdx: a query on the attribute cube, rows only.)
    name = "Trundlewick"
    made.append(("dimension", name))
    dimension = grove(name)
    dimension.default_hierarchy.add_element_attribute("Trun Colour", "String")
    tm1.dimensions.create(dimension)

    with pytest.warns(DeprecationWarning):
        names = tm1.dimensions.execute_mdx(name, "{TM1FILTERBYLEVEL({TM1SUBSETALL([Trundlewick])}, 0)}")
    assert names == ["Trun Alder", "Trun Birch", "Trun Note"]


def test_attributes_given_with_a_new_dimension_are_made(tm1, made):
    name = "Trundlewick"
    made.append(("dimension", name))
    dimension = grove(name)
    hierarchy = dimension.default_hierarchy
    hierarchy.add_element_attribute("Trun Colour", "String")
    hierarchy.add_element_attribute("Trun Height", "Numeric")
    hierarchy.add_element_attribute("Trun Nickname", "Alias")
    tm1.dimensions.create(dimension)

    got = tm1.dimensions.get(name).default_hierarchy.element_attributes
    assert [(a.name, a.attribute_type) for a in got] == [
        ("Trun Colour", "String"),
        ("Trun Height", "Numeric"),
        ("Trun Nickname", "Alias"),
    ]
    assert got == [ElementAttribute("Trun Colour", "String"), "Trun Height", "Trun Nickname"]
