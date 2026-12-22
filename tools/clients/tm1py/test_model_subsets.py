"""Subsets: a list of elements or an MDX set, public or one's own.

The dimension all scenarios start from (Yorvane):

    Yor Wood      (consolidated)
        Yor Ash, Yor Elm, Yor Oak, Yor Fir   (numeric, each x 1)

`members` reads what a subset holds with a plain request
(GET .../Subsets('s')/Elements?$select=Name), so that the scenarios of
making and changing subsets do not hang on the one request of TM1py that
reads a subset back (it has scenarios of its own, below).
"""

import secrets

import pytest
from TM1py.Exceptions import TM1pyRestException
from TM1py.Objects import Dimension, Element, ElementAttribute, Hierarchy, Subset, User

from conftest import connect

D = "Yorvane"
ALT = "Yor By Height"
LEAVES = ["Yor Ash", "Yor Elm", "Yor Oak", "Yor Fir"]
EVERY_LEAF = "{TM1FILTERBYLEVEL({TM1SUBSETALL([Yorvane].[Yorvane])}, 0)}"
OTHER = "Yor Visitor"

READ_BACK = (
    "server gap: SubsetService.get asks GET .../Subsets('s')?$expand=Hierarchy($select=Dimension,Name),"
    "Elements($select=Name)&$select=*,Alias (SubsetService.py:52-60); answered 400, code 278, "
    "'\"Alias\" is not a valid property of type \"Subset\".'"
)
PUT_REF = (
    "server gap: PUT .../Subsets('s')/Elements/$ref with a list of {'@odata.id': ...} "
    "(SubsetService.update_static_elements, SubsetService.py:296-316; SubsetService.update of a static subset "
    "goes through it) is answered 400, code 278, \"Unexpected path segment '$ref'.\""
)
SAVE_AS = (
    "server gap: POST .../Subsets('s')/tm1.SaveAs with {Name, MakePrivate, MakeStatic} "
    "(SubsetService.make_static, SubsetService.py:107-133) is answered 404, code 278, "
    "\"'tm1.SaveAs' is not a property or action of Subset.\""
)


@pytest.fixture
def yorvane(tm1):
    """The dimension above, new for the scenario and gone after it."""
    if tm1.dimensions.exists(D):
        tm1.dimensions.delete(D)
    elements = [Element("Yor Wood", "Consolidated")] + [Element(name, "Numeric") for name in LEAVES]
    edges = {("Yor Wood", name): 1 for name in LEAVES}
    tm1.dimensions.create(Dimension(D, [Hierarchy(D, D, elements=elements, edges=edges)]))
    yield D
    # (Its subsets, the caller's own too, go with it.)
    if tm1.dimensions.exists(D):
        tm1.dimensions.delete(D)


@pytest.fixture
def visitor(tm1, server, yorvane):
    """A second user, signed in, who is no administrator: gone afterwards."""

    def remove():
        try:
            tm1.connection.DELETE(f"/Users('{OTHER}')")
        except TM1pyRestException as missing:
            assert missing.status_code == 404

    remove()
    password = secrets.token_urlsafe(18)
    tm1.security.create_user(User(OTHER, groups=[], password=password))
    other = connect({**server, "user": OTHER, "password": password})
    yield other
    other.logout()
    remove()


def members(tm1, name, private=False, hierarchy=D):
    kind = "PrivateSubsets" if private else "Subsets"
    answer = tm1.connection.GET(f"/Dimensions('{D}')/Hierarchies('{hierarchy}')/{kind}('{name}')/Elements?$select=Name")
    return [element["Name"] for element in answer.json()["value"]]


def test_a_list_of_elements_is_made_a_subset(tm1, yorvane):
    assert tm1.subsets.get_all_names(D, D) == []
    assert not tm1.subsets.exists("Yor Pick", D, D)

    assert tm1.subsets.create(Subset("Yor Pick", D, D, elements=["Yor Oak", "Yor Ash"])).status_code == 201

    assert tm1.subsets.exists("Yor Pick", D, D)
    assert tm1.subsets.exists("YORPICK", D)
    assert tm1.subsets.get_all_names(D, D) == ["Yor Pick"]
    assert tm1.subsets.get_all_names(D) == ["Yor Pick"]
    # In the order given, not that of the dimension.
    assert members(tm1, "Yor Pick") == ["Yor Oak", "Yor Ash"]
    assert tm1.hierarchies.get(D, D).subsets == ["Yor Pick"]
    assert tm1.elements.execute_set_mdx_element_names("{TM1SubsetToSet([Yorvane].[Yorvane], 'Yor Pick')}") == [
        "Yor Oak",
        "Yor Ash",
    ]


@pytest.mark.xfail(strict=True, reason=READ_BACK)
def test_a_list_subset_is_read_back(tm1, yorvane):
    tm1.subsets.create(Subset("Yor Pick", D, D, elements=["Yor Oak", "Yor Ash"]))

    subset = tm1.subsets.get("Yor Pick", D, D)
    assert subset.name == "Yor Pick"
    assert subset.dimension_name == D
    assert subset.hierarchy_name == D
    assert subset.elements == ["Yor Oak", "Yor Ash"]
    assert subset.expression is None
    assert subset.is_static
    assert not subset.alias
    assert tm1.subsets.get_element_names(D, D, "Yor Pick") == ["Yor Oak", "Yor Ash"]
    assert tm1.subsets.get("yorpick", D).elements == ["Yor Oak", "Yor Ash"]


def test_an_mdx_set_is_made_a_subset(tm1, yorvane):
    assert tm1.subsets.create(Subset("Yor Leaves", D, D, expression=EVERY_LEAF)).status_code == 201

    assert tm1.subsets.get_all_names(D, D) == ["Yor Leaves"]
    assert members(tm1, "Yor Leaves") == LEAVES
    # It follows the dimension.
    tm1.elements.create(D, D, Element("Yor Yew", "Numeric"))
    tm1.elements.delete(D, D, "Yor Elm")
    assert members(tm1, "Yor Leaves") == ["Yor Ash", "Yor Oak", "Yor Fir", "Yor Yew"]
    assert tm1.elements.execute_set_mdx_element_names("{[Yorvane].[Yorvane].[Yor Leaves]}") == [
        "Yor Ash",
        "Yor Oak",
        "Yor Fir",
        "Yor Yew",
    ]


@pytest.mark.xfail(strict=True, reason=READ_BACK)
def test_an_mdx_subset_is_read_back(tm1, yorvane):
    tm1.subsets.create(Subset("Yor Leaves", D, D, expression=EVERY_LEAF))

    subset = tm1.subsets.get("Yor Leaves", D, D)
    assert subset.name == "Yor Leaves"
    assert subset.expression == EVERY_LEAF
    assert subset.is_dynamic
    assert subset.elements == []
    assert tm1.subsets.get_element_names(D, D, "Yor Leaves") == LEAVES
    assert tm1.subsets.get_element_names(D, D, subset) == LEAVES


def test_the_members_of_an_mdx_subset_held_as_an_object_are_read(tm1, yorvane):
    # (With the object in hand TM1py runs its expression: no subset is read back.)
    subset = Subset("Yor Leaves", D, D, expression="{[Yorvane].[Yorvane].[Yor Wood].Children}")
    assert tm1.subsets.get_element_names(D, D, subset) == LEAVES


def test_a_subset_of_ones_own_and_a_public_one_of_the_same_name(tm1, yorvane):
    assert tm1.subsets.create(Subset("Yor Pick", D, D, elements=["Yor Fir"]), private=True).status_code == 201

    assert tm1.subsets.exists("Yor Pick", D, D, private=True)
    assert not tm1.subsets.exists("Yor Pick", D, D, private=False)
    assert tm1.subsets.get_all_names(D, D, private=True) == ["Yor Pick"]
    assert tm1.subsets.get_all_names(D, D, private=False) == []
    assert members(tm1, "Yor Pick", private=True) == ["Yor Fir"]

    # A public one of the same name is another subset.
    tm1.subsets.create(Subset("Yor Pick", D, D, elements=["Yor Ash", "Yor Elm"]), private=False)
    assert tm1.subsets.get_all_names(D, D, private=False) == ["Yor Pick"]
    assert members(tm1, "Yor Pick", private=False) == ["Yor Ash", "Yor Elm"]
    assert members(tm1, "Yor Pick", private=True) == ["Yor Fir"]

    # Each is deleted on its own.
    assert tm1.subsets.delete("Yor Pick", D, D, private=True).status_code == 204
    assert not tm1.subsets.exists("Yor Pick", D, D, private=True)
    assert tm1.subsets.exists("Yor Pick", D, D, private=False)
    assert members(tm1, "Yor Pick") == ["Yor Ash", "Yor Elm"]


def test_another_user_sees_the_public_subsets_and_not_ones_own(tm1, yorvane, visitor):
    tm1.subsets.create(Subset("Yor Shared", D, D, elements=["Yor Ash"]), private=False)
    tm1.subsets.create(Subset("Yor Mine", D, D, elements=["Yor Elm"]), private=True)

    assert visitor.subsets.get_all_names(D, D, private=False) == ["Yor Shared"]
    assert visitor.subsets.get_all_names(D, D, private=True) == []
    assert visitor.subsets.exists("Yor Shared", D, D)
    assert not visitor.subsets.exists("Yor Mine", D, D, private=True)
    assert not visitor.subsets.exists("Yor Mine", D, D, private=False)
    assert members(visitor, "Yor Shared") == ["Yor Ash"]

    # The other user's own subset of the same name is theirs alone.
    assert visitor.subsets.create(Subset("Yor Mine", D, D, elements=["Yor Oak", "Yor Fir"]), private=True).status_code == 201
    assert members(visitor, "Yor Mine", private=True) == ["Yor Oak", "Yor Fir"]
    assert members(tm1, "Yor Mine", private=True) == ["Yor Elm"]
    assert tm1.subsets.get_all_names(D, D, private=True) == ["Yor Mine"]
    assert visitor.subsets.delete("Yor Mine", D, D, private=True).status_code == 204
    assert members(tm1, "Yor Mine", private=True) == ["Yor Elm"]


def test_a_subset_is_not_made_twice(tm1, yorvane):
    tm1.subsets.create(Subset("Yor Pick", D, D, elements=["Yor Oak"]))
    for again in ("Yor Pick", "YORPICK"):
        with pytest.raises(TM1pyRestException) as refused:
            tm1.subsets.create(Subset(again, D, D, elements=["Yor Ash"]))
        assert refused.value.status_code == 400, again
    assert tm1.subsets.get_all_names(D, D) == ["Yor Pick"]
    assert members(tm1, "Yor Pick") == ["Yor Oak"]


def test_a_subset_of_an_element_that_is_not_there_is_refused(tm1, yorvane):
    with pytest.raises(TM1pyRestException) as refused:
        tm1.subsets.create(Subset("Yor Pick", D, D, elements=["Yor Ash", "Yor Nowhere"]))
    assert 400 <= refused.value.status_code < 500
    assert tm1.subsets.get_all_names(D, D) == []


@pytest.mark.xfail(strict=True, reason=PUT_REF)
def test_the_elements_of_a_list_subset_are_replaced(tm1, yorvane):
    tm1.subsets.create(Subset("Yor Pick", D, D, elements=["Yor Oak", "Yor Ash"]))

    tm1.subsets.update_static_elements("Yor Pick", D, D, elements=["Yor Fir", "Yor Elm", "Yor Oak"])
    assert members(tm1, "Yor Pick") == ["Yor Fir", "Yor Elm", "Yor Oak"]

    # The same through update, with the subset as an object.
    tm1.subsets.update(Subset("Yor Pick", D, D, elements=["Yor Ash"]))
    assert members(tm1, "Yor Pick") == ["Yor Ash"]
    tm1.subsets.update_or_create(Subset("Yor Pick", D, D, elements=["Yor Elm", "Yor Ash"]))
    assert members(tm1, "Yor Pick") == ["Yor Elm", "Yor Ash"]
    assert tm1.subsets.get_all_names(D, D) == ["Yor Pick"]

    # One's own.
    tm1.subsets.create(Subset("Yor Mine", D, D, elements=["Yor Oak"]), private=True)
    tm1.subsets.update(Subset("Yor Mine", D, D, elements=["Yor Fir", "Yor Ash"]), private=True)
    assert members(tm1, "Yor Mine", private=True) == ["Yor Fir", "Yor Ash"]


def test_the_expression_of_an_mdx_subset_is_replaced(tm1, yorvane):
    tm1.subsets.create(Subset("Yor Leaves", D, D, expression=EVERY_LEAF))

    changed = Subset("Yor Leaves", D, D, expression="{[Yorvane].[Yorvane].[Yor Wood]}")
    assert tm1.subsets.update(changed).status_code == 200
    assert members(tm1, "Yor Leaves") == ["Yor Wood"]

    again = Subset("Yor Leaves", D, D, expression="{HEAD({[Yorvane].[Yorvane].[Yor Wood].Children}, 2)}")
    tm1.subsets.update_or_create(again)
    assert members(tm1, "Yor Leaves") == ["Yor Ash", "Yor Elm"]
    assert tm1.subsets.get_all_names(D, D) == ["Yor Leaves"]


def test_a_list_subset_is_given_an_expression(tm1, yorvane):
    tm1.subsets.create(Subset("Yor Pick", D, D, elements=["Yor Oak"]))
    tm1.subsets.update(Subset("Yor Pick", D, D, expression="{[Yorvane].[Yorvane].[Yor Wood].Children}"))
    assert members(tm1, "Yor Pick") == LEAVES
    tm1.elements.delete(D, D, "Yor Fir")
    assert members(tm1, "Yor Pick") == ["Yor Ash", "Yor Elm", "Yor Oak"]


def test_update_or_create_makes_a_subset_that_is_not_there(tm1, yorvane):
    tm1.subsets.update_or_create(Subset("Yor Pick", D, D, elements=["Yor Elm"]))
    tm1.subsets.update_or_create(Subset("Yor Mine", D, D, elements=["Yor Fir"]), private=True)
    assert members(tm1, "Yor Pick") == ["Yor Elm"]
    assert members(tm1, "Yor Mine", private=True) == ["Yor Fir"]
    assert tm1.subsets.get_all_names(D, D) == ["Yor Pick"]
    assert tm1.subsets.get_all_names(D, D, private=True) == ["Yor Mine"]


def test_a_list_subset_is_emptied(tm1, yorvane):
    tm1.subsets.create(Subset("Yor Pick", D, D, elements=["Yor Oak", "Yor Ash"]))
    tm1.subsets.create(Subset("Yor Mine", D, D, elements=["Yor Elm"]), private=True)

    assert tm1.subsets.delete_elements_from_static_subset(D, D, "Yor Pick", private=False).status_code == 204
    assert members(tm1, "Yor Pick") == []
    assert tm1.subsets.exists("Yor Pick", D, D)
    assert members(tm1, "Yor Mine", private=True) == ["Yor Elm"]
    assert tm1.subsets.delete_elements_from_static_subset(D, D, "Yor Mine", private=True).status_code == 204
    assert members(tm1, "Yor Mine", private=True) == []
    # The elements themselves stay.
    assert tm1.elements.get_number_of_elements(D, D) == 5


@pytest.mark.xfail(strict=True, reason=SAVE_AS)
@pytest.mark.parametrize("private", [False, True])
def test_an_mdx_subset_is_made_a_list(tm1, yorvane, private):
    tm1.subsets.create(Subset("Yor Leaves", D, D, expression=EVERY_LEAF), private=private)

    tm1.subsets.make_static("Yor Leaves", D, D, private=private)

    # The members it had then; it no longer follows the dimension.
    tm1.elements.create(D, D, Element("Yor Yew", "Numeric"))
    assert members(tm1, "Yor Leaves", private=private) == LEAVES
    raw = tm1.connection.GET(
        f"/Dimensions('{D}')/Hierarchies('{D}')/{'PrivateSubsets' if private else 'Subsets'}('Yor Leaves')"
    ).json()
    assert not raw["Expression"]


def test_a_subset_is_deleted(tm1, yorvane):
    tm1.subsets.create(Subset("Yor Pick", D, D, elements=["Yor Oak"]))
    tm1.subsets.create(Subset("Yor Leaves", D, D, expression=EVERY_LEAF))

    assert tm1.subsets.delete("Yor Pick", D, D).status_code == 204
    assert not tm1.subsets.exists("Yor Pick", D, D)
    assert tm1.subsets.get_all_names(D, D) == ["Yor Leaves"]
    with pytest.raises(TM1pyRestException) as missing:
        tm1.subsets.delete("Yor Pick", D, D)
    assert missing.value.status_code == 404
    # No hierarchy named: that of the dimension's name.
    assert tm1.subsets.delete("Yor Leaves", D).status_code == 204
    assert tm1.subsets.get_all_names(D, D) == []
    assert tm1.elements.get_number_of_elements(D, D) == 5


def test_an_element_deleted_from_the_dimension_leaves_the_list_subsets(tm1, yorvane):
    tm1.subsets.create(Subset("Yor Pick", D, D, elements=["Yor Oak", "Yor Ash", "Yor Fir"]))
    tm1.elements.delete(D, D, "Yor Ash")
    assert members(tm1, "Yor Pick") == ["Yor Oak", "Yor Fir"]


def test_subsets_belong_to_one_hierarchy(tm1, yorvane):
    tm1.hierarchies.create(
        Hierarchy(
            ALT,
            D,
            elements=[Element("Yor Ash", "Numeric"), Element("Yor Fir", "Numeric"), Element("Yor Tall", "Consolidated")],
            edges={("Yor Tall", "Yor Ash"): 1, ("Yor Tall", "Yor Fir"): 1},
        )
    )
    tm1.subsets.create(Subset("Yor Tall Ones", D, ALT, expression="{[Yorvane].[Yor By Height].[Yor Tall].Children}"))
    tm1.subsets.create(Subset("Yor Pick", D, ALT, elements=["Yor Tall", "Yor Fir"]))
    tm1.subsets.create(Subset("Yor Pick", D, D, elements=["Yor Oak"]))

    assert tm1.subsets.get_all_names(D, ALT) == ["Yor Tall Ones", "Yor Pick"]
    assert tm1.subsets.get_all_names(D, D) == ["Yor Pick"]
    assert tm1.subsets.get_all_names(D, "Leaves") == []
    assert members(tm1, "Yor Tall Ones", hierarchy=ALT) == ["Yor Ash", "Yor Fir"]
    assert members(tm1, "Yor Pick", hierarchy=ALT) == ["Yor Tall", "Yor Fir"]
    assert members(tm1, "Yor Pick") == ["Yor Oak"]
    assert tm1.subsets.exists("Yor Tall Ones", D, ALT)
    assert not tm1.subsets.exists("Yor Tall Ones", D, D)
    assert sorted(tm1.hierarchies.get(D, ALT).subsets) == ["Yor Pick", "Yor Tall Ones"]

    # They go with their hierarchy.
    tm1.hierarchies.delete(D, ALT)
    assert tm1.subsets.get_all_names(D, D) == ["Yor Pick"]
    assert members(tm1, "Yor Pick") == ["Yor Oak"]


@pytest.mark.xfail(strict=True, reason=READ_BACK)
def test_a_subset_shows_its_elements_by_an_alias(tm1, yorvane):
    tm1.elements.create_element_attribute(D, D, ElementAttribute("Yor Latin", "Alias"))
    tm1.cells.write_values("}ElementAttributes_" + D, {("Yor Oak", "Yor Latin"): "Quercus"})

    tm1.subsets.create(Subset("Yor Pick", D, D, alias="Yor Latin", elements=["Yor Oak", "Yor Ash"]))
    tm1.subsets.create(Subset("Yor Leaves", D, D, alias="Yor Latin", expression=EVERY_LEAF))

    assert tm1.subsets.get("Yor Pick", D, D).alias == "Yor Latin"
    assert tm1.subsets.get("Yor Pick", D, D).elements == ["Yor Oak", "Yor Ash"]
    assert tm1.subsets.get("Yor Leaves", D, D).alias == "Yor Latin"


def test_a_list_subset_is_made_of_elements_named_by_their_alias(tm1, yorvane):
    tm1.elements.create_element_attribute(D, D, ElementAttribute("Yor Latin", "Alias"))
    tm1.cells.write_values("}ElementAttributes_" + D, {("Yor Oak", "Yor Latin"): "Quercus"})

    tm1.subsets.create(Subset("Yor Pick", D, D, elements=["Quercus", "Yor Ash"]))
    assert members(tm1, "Yor Pick") == ["Yor Oak", "Yor Ash"]
