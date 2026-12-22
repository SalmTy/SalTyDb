"""Elements: read one by one and in lists, by type, level and name pattern,
their parents and what lies under a consolidation, made, changed, deleted,
and asked for with MDX sets.

Every scenario works on a dimension of its own (invented names), made new
for it and taken away afterwards.

The hierarchy all scenarios start from:

    Flum Everything          (consolidated, level 2)
        Flum Coast    x 1    (consolidated, level 1)
            Flum North x 1
            Flum South x 1
        Flum Inland   x 2    (consolidated, level 1)
            Flum East  x 1
            Flum West  x -1
    Flum Memo                (string, no parent)
"""

import pytest
from TM1py.Exceptions import TM1pyException, TM1pyRestException
from TM1py.Objects import Dimension, Element, Hierarchy

D = "Flumpet"

ELEMENTS = [
    ("Flum North", "Numeric"),
    ("Flum South", "Numeric"),
    ("Flum East", "Numeric"),
    ("Flum West", "Numeric"),
    ("Flum Memo", "String"),
    ("Flum Coast", "Consolidated"),
    ("Flum Inland", "Consolidated"),
    ("Flum Everything", "Consolidated"),
]
EDGES = {
    ("Flum Coast", "Flum North"): 1,
    ("Flum Coast", "Flum South"): 1,
    ("Flum Inland", "Flum East"): 1,
    ("Flum Inland", "Flum West"): -1,
    ("Flum Everything", "Flum Coast"): 1,
    ("Flum Everything", "Flum Inland"): 2,
}
NAMES = [name for name, _ in ELEMENTS]


@pytest.fixture
def flumpet(tm1):
    """The dimension above, new for the scenario and gone after it."""
    if tm1.dimensions.exists(D):
        tm1.dimensions.delete(D)
    hierarchy = Hierarchy(D, D, elements=[Element(n, t) for n, t in ELEMENTS], edges=EDGES)
    tm1.dimensions.create(Dimension(D, [hierarchy]))
    yield D
    if tm1.dimensions.exists(D):
        tm1.dimensions.delete(D)


def test_one_element_is_read(tm1, flumpet):
    coast = tm1.elements.get(D, D, "Flum Coast")
    assert coast.name == "Flum Coast"
    assert coast.element_type == Element.Types.CONSOLIDATED
    assert coast.index == 6
    assert coast.unique_name == "[Flumpet].[Flumpet].[Flum Coast]"
    memo = tm1.elements.get(D, D, "Flum Memo")
    assert (memo.name, str(memo.element_type), memo.index) == ("Flum Memo", "String", 5)

    with pytest.raises(TM1pyRestException) as missing:
        tm1.elements.get(D, D, "Flum Nowhere")
    assert missing.value.status_code == 404


def test_an_element_is_found_whatever_the_case_and_spaces_of_its_name(tm1, flumpet):
    assert tm1.elements.exists(D, D, "FLUMCOAST")
    assert tm1.elements.exists(D, D, "flum  coast")
    assert not tm1.elements.exists(D, D, "Flum Coast 2")
    # The name as it was made, whatever was asked for.
    assert tm1.elements.get_element_principal_name(D, D, "fLuMcOaSt") == "Flum Coast"


def test_elements_are_counted_by_type(tm1, flumpet):
    assert tm1.elements.get_number_of_elements(D, D) == 8
    assert tm1.elements.get_number_of_consolidated_elements(D, D) == 3
    assert tm1.elements.get_number_of_leaf_elements(D, D) == 5
    assert tm1.elements.get_number_of_numeric_elements(D, D) == 4
    assert tm1.elements.get_number_of_string_elements(D, D) == 1


def test_elements_are_listed_by_type(tm1, flumpet):
    assert tm1.elements.get_element_names(D, D) == NAMES
    assert tm1.elements.get_leaf_element_names(D, D) == [
        "Flum North",
        "Flum South",
        "Flum East",
        "Flum West",
        "Flum Memo",
    ]
    assert tm1.elements.get_numeric_element_names(D, D) == ["Flum North", "Flum South", "Flum East", "Flum West"]
    assert tm1.elements.get_string_element_names(D, D) == ["Flum Memo"]
    assert tm1.elements.get_consolidated_element_names(D, D) == ["Flum Coast", "Flum Inland", "Flum Everything"]

    # The same as objects ($expand=*).
    def seen(elements):
        return [(e.name, str(e.element_type), e.index) for e in elements]

    assert seen(tm1.elements.get_elements(D, D)) == [(n, t, None) for n, t in ELEMENTS]
    assert seen(tm1.elements.get_leaf_elements(D, D)) == [
        ("Flum North", "Numeric", 1),
        ("Flum South", "Numeric", 2),
        ("Flum East", "Numeric", 3),
        ("Flum West", "Numeric", 4),
        ("Flum Memo", "String", 5),
    ]
    assert seen(tm1.elements.get_numeric_elements(D, D)) == [
        ("Flum North", "Numeric", 1),
        ("Flum South", "Numeric", 2),
        ("Flum East", "Numeric", 3),
        ("Flum West", "Numeric", 4),
    ]
    assert seen(tm1.elements.get_string_elements(D, D)) == [("Flum Memo", "String", 5)]
    assert seen(tm1.elements.get_consolidated_elements(D, D)) == [
        ("Flum Coast", "Consolidated", 6),
        ("Flum Inland", "Consolidated", 7),
        ("Flum Everything", "Consolidated", 8),
    ]


def test_the_types_of_all_elements_are_read_at_once(tm1, flumpet):
    assert dict(tm1.elements.get_element_types(D, D).items()) == dict(ELEMENTS)
    assert dict(tm1.elements.get_element_types(D, D, skip_consolidations=True).items()) == {
        "Flum North": "Numeric",
        "Flum South": "Numeric",
        "Flum East": "Numeric",
        "Flum West": "Numeric",
        "Flum Memo": "String",
    }
    assert dict(tm1.elements.get_element_types_from_all_hierarchies(D).items()) == dict(ELEMENTS)
    assert dict(tm1.elements.get_element_types_from_all_hierarchies(D, skip_consolidations=True).items()) == {
        "Flum North": "Numeric",
        "Flum South": "Numeric",
        "Flum East": "Numeric",
        "Flum West": "Numeric",
        "Flum Memo": "String",
    }


def test_elements_are_filtered_by_type_and_level(tm1, flumpet):
    names = tm1.elements.get_element_names
    assert names(D, D, element_type="consolidated") == ["Flum Coast", "Flum Inland", "Flum Everything"]
    assert names(D, D, element_type=Element.Types.STRING) == ["Flum Memo"]
    assert names(D, D, element_type=[2, 3]) == ["Flum Memo", "Flum Coast", "Flum Inland", "Flum Everything"]
    assert names(D, D, level=1) == ["Flum Coast", "Flum Inland"]
    assert names(D, D, level=2) == ["Flum Everything"]
    assert names(D, D, level=3) == []
    assert names(D, D, element_type="numeric", level=0) == ["Flum North", "Flum South", "Flum East", "Flum West"]
    assert tm1.elements.get_elements_by_level(D, D, 0) == [
        "Flum North",
        "Flum South",
        "Flum East",
        "Flum West",
        "Flum Memo",
    ]
    assert [(e.name, str(e.element_type)) for e in tm1.elements.get_elements(D, D, element_type="string")] == [
        ("Flum Memo", "String")
    ]


@pytest.mark.xfail(strict=True, reason="server gap: $filter=endswith(tolower(replace(Name,' ','')),'st') on Elements (ElementService._pattern_to_odata) is answered 400, code 278, 'Function replace unknown or currently not supported!'")
def test_elements_are_filtered_by_a_pattern_of_their_names(tm1, flumpet):
    # (The pattern is matched without case and spaces:
    # tolower(replace(Name,' ','')) in the $filter.)
    names = tm1.elements.get_element_names
    assert names(D, D, name_pattern="*st") == ["Flum East", "Flum West", "Flum Coast"]
    assert names(D, D, name_pattern="flum c*") == ["Flum Coast"]
    assert names(D, D, name_pattern="*o*t") == ["Flum Coast"]
    assert names(D, D, name_pattern="FLUM MEMO") == ["Flum Memo"]
    assert names(D, D, name_pattern="*") == NAMES
    assert names(D, D, name_pattern="*st", level=0) == ["Flum East", "Flum West"]
    assert names(D, D, name_pattern="*st", element_type=3) == ["Flum Coast"]
    assert tm1.elements.get_elements_filtered_by_wildcard(D, D, "LAND") == ["Flum Inland"]
    assert tm1.elements.get_elements_filtered_by_wildcard(D, D, "land", level=0) == []


def test_the_levels_are_counted_and_named(tm1, flumpet):
    assert tm1.elements.get_levels_count(D, D) == 3
    assert tm1.elements.get_level_names(D, D, descending=False) == ["level000", "level001", "level002"]
    assert tm1.elements.get_level_names(D, D) == ["level002", "level001", "level000"]


def test_the_parents_of_an_element_are_read(tm1, flumpet):
    assert tm1.elements.get_parents(D, D, "Flum North") == ["Flum Coast"]
    assert tm1.elements.get_parents(D, D, "FLUMINLAND") == ["Flum Everything"]
    assert tm1.elements.get_parents(D, D, "Flum Everything") == []
    assert tm1.elements.get_parents(D, D, "Flum Memo") == []
    with pytest.raises(TM1pyRestException) as missing:
        tm1.elements.get_parents(D, D, "Flum Nowhere")
    assert missing.value.status_code == 404

    assert tm1.elements.get_parents_of_all_elements(D, D) == {
        "Flum North": ["Flum Coast"],
        "Flum South": ["Flum Coast"],
        "Flum East": ["Flum Inland"],
        "Flum West": ["Flum Inland"],
        "Flum Memo": [],
        "Flum Coast": ["Flum Everything"],
        "Flum Inland": ["Flum Everything"],
        "Flum Everything": [],
    }


@pytest.mark.xfail(strict=True, reason="server gap: get_members_under_consolidation without max_depth nests $expand=Components(...) 99 deep (ElementService.py:1313-1319); answered 400, code 278, '$expand is nested too deeply.' (12 deep is answered, 20 is not)")
def test_what_lies_under_a_consolidation_is_read(tm1, flumpet):
    under = tm1.elements.get_members_under_consolidation
    assert under(D, D, "Flum Everything") == [
        "Flum Coast",
        "Flum North",
        "Flum South",
        "Flum Inland",
        "Flum East",
        "Flum West",
    ]
    assert under(D, D, "Flum Everything", leaves_only=True) == ["Flum North", "Flum South", "Flum East", "Flum West"]
    assert under(D, D, "Flum Inland") == ["Flum East", "Flum West"]
    assert tm1.elements.get_leaves_under_consolidation(D, D, "Flum Coast") == ["Flum North", "Flum South"]
    # A leaf is its own only member.
    assert under(D, D, "Flum North") == ["Flum North"]


def test_what_lies_under_a_consolidation_is_read_to_a_depth(tm1, flumpet):
    under = tm1.elements.get_members_under_consolidation
    assert under(D, D, "Flum Everything", max_depth=1) == ["Flum Coast", "Flum Inland"]
    assert under(D, D, "Flum Everything", max_depth=2) == [
        "Flum Coast",
        "Flum North",
        "Flum South",
        "Flum Inland",
        "Flum East",
        "Flum West",
    ]
    assert under(D, D, "Flum Everything", max_depth=5) == under(D, D, "Flum Everything", max_depth=2)
    assert under(D, D, "Flum Everything", max_depth=5, leaves_only=True) == [
        "Flum North",
        "Flum South",
        "Flum East",
        "Flum West",
    ]
    assert under(D, D, "Flum Inland", max_depth=3) == ["Flum East", "Flum West"]
    assert tm1.elements.get_leaves_under_consolidation(D, D, "Flum Coast", max_depth=1) == ["Flum North", "Flum South"]
    assert tm1.elements.get_leaves_under_consolidation(D, D, "Flum Everything", max_depth=1) == []
    # A leaf is its own only member.
    assert under(D, D, "Flum North", max_depth=2) == ["Flum North"]
    with pytest.raises(TM1pyRestException) as missing:
        under(D, D, "Flum Nowhere", max_depth=2)
    assert missing.value.status_code == 404


@pytest.mark.xfail(strict=True, reason="server gap: get_edges_under_consolidation without max_depth nests $expand=Edges($expand=Component(...)) 99 times, 198 deep (ElementService.py:1259-1270); answered 400, code 278, '$expand is nested too deeply.'")
def test_the_edges_under_a_consolidation_are_read(tm1, flumpet):
    edges = tm1.elements.get_edges_under_consolidation(D, D, "Flum Everything")
    assert dict(edges.items()) == EDGES
    # Only those below it: the edge from its own parent is not one of them.
    edges = tm1.elements.get_edges_under_consolidation(D, D, "Flum Inland")
    assert dict(edges.items()) == {("Flum Inland", "Flum East"): 1, ("Flum Inland", "Flum West"): -1}


def test_the_edges_under_a_consolidation_are_read_to_a_depth(tm1, flumpet):
    under = tm1.elements.get_edges_under_consolidation
    assert dict(under(D, D, "Flum Everything", max_depth=1).items()) == {
        ("Flum Everything", "Flum Coast"): 1,
        ("Flum Everything", "Flum Inland"): 2,
    }
    assert dict(under(D, D, "Flum Everything", max_depth=2).items()) == EDGES
    assert dict(under(D, D, "Flum Everything", max_depth=4).items()) == EDGES
    # Only those below it: the edge from its own parent is not one of them.
    assert dict(under(D, D, "Flum Inland", max_depth=1).items()) == {
        ("Flum Inland", "Flum East"): 1,
        ("Flum Inland", "Flum West"): -1,
    }
    assert dict(under(D, D, "Flum Inland", max_depth=3).items()) == {
        ("Flum Inland", "Flum East"): 1,
        ("Flum Inland", "Flum West"): -1,
    }
    with pytest.raises(TM1pyRestException) as missing:
        under(D, D, "Flum Nowhere", max_depth=1)
    assert missing.value.status_code == 404


def test_an_element_is_made_and_deleted(tm1, flumpet):
    assert tm1.elements.create(D, D, Element("Flum Island", "Numeric")).status_code == 201
    assert tm1.elements.exists(D, D, "Flum Island")
    assert tm1.elements.get_element_names(D, D) == NAMES + ["Flum Island"]
    assert tm1.elements.get(D, D, "Flum Island").index == 9
    assert tm1.elements.get_number_of_elements(D, D) == 9

    # Made twice: refused, and still there once.
    with pytest.raises(TM1pyRestException) as refused:
        tm1.elements.create(D, D, Element("Flum Island", "Numeric"))
    assert 400 <= refused.value.status_code < 500
    assert tm1.elements.get_number_of_elements(D, D) == 9

    assert tm1.elements.delete(D, D, "Flum Island").status_code == 204
    assert not tm1.elements.exists(D, D, "Flum Island")
    assert tm1.elements.get_element_names(D, D) == NAMES
    with pytest.raises(TM1pyRestException) as missing:
        tm1.elements.delete(D, D, "Flum Island")
    assert missing.value.status_code == 404


def test_update_or_create_makes_an_element_that_is_not_there(tm1, flumpet):
    assert tm1.elements.update_or_create(D, D, Element("Flum Island", "String")).status_code == 201
    assert tm1.elements.get(D, D, "Flum Island").element_type == Element.Types.STRING
    assert tm1.elements.get_number_of_elements(D, D) == 9


@pytest.mark.xfail(strict=True, reason='server gap: PATCH .../Elements(\'e\') with {"Name": ..., "Type": "String"} (ElementService.update, ElementService.py:72-76) is answered 400, code 278, \'Element PATCH is not supported for the given properties.\'')
def test_the_type_of_an_element_is_changed(tm1, flumpet):
    tm1.elements.update(D, D, Element("Flum South", "String"))
    assert tm1.elements.get(D, D, "Flum South").element_type == Element.Types.STRING
    assert tm1.elements.get_string_element_names(D, D) == ["Flum South", "Flum Memo"]
    assert tm1.elements.get_number_of_elements(D, D) == 8

    tm1.elements.update_or_create(D, D, Element("Flum Memo", "Numeric"))
    assert tm1.elements.get(D, D, "Flum Memo").element_type == Element.Types.NUMERIC
    assert tm1.elements.get_string_element_names(D, D) == ["Flum South"]


def test_deleting_a_consolidation_leaves_its_components(tm1, flumpet):
    tm1.elements.delete(D, D, "Flum Coast")
    assert tm1.elements.get_element_names(D, D) == [n for n in NAMES if n != "Flum Coast"]
    assert tm1.elements.get_edges(D, D) == {
        ("Flum Inland", "Flum East"): 1,
        ("Flum Inland", "Flum West"): -1,
        ("Flum Everything", "Flum Inland"): 2,
    }
    assert tm1.elements.get_parents(D, D, "Flum North") == []


@pytest.mark.xfail(strict=True, reason='server gap: POST .../Elements with a list of elements as its body (ElementService.add_elements, ElementService.py:1574-1576) is answered 400, code 278, "\'Name\' is required."')
def test_several_elements_are_added_in_one_request(tm1, flumpet):
    added = [Element("Flum Reef", "Numeric"), Element("Flum Log", "String"), Element("Flum Sea", "Consolidated")]
    assert tm1.elements.add_elements(D, D, added).status_code in (200, 201)
    assert tm1.elements.get_element_names(D, D) == NAMES + ["Flum Reef", "Flum Log", "Flum Sea"]
    assert tm1.elements.get_element_types(D, D)["Flum Sea"] == "Consolidated"
    assert tm1.elements.get_element_types(D, D)["Flum Log"] == "String"

    # One of them is there already: refused.
    with pytest.raises(TM1pyRestException) as refused:
        tm1.hierarchies.add_elements(D, D, [Element("Flum Tide", "Numeric"), Element("Flum Reef", "Numeric")])
    assert 400 <= refused.value.status_code < 500
    assert tm1.elements.get_number_of_elements(D, D) == 11


def test_several_elements_are_deleted_at_once(tm1, flumpet):
    # (Read the hierarchy, take them out, write it back.)
    tm1.elements.delete_elements(D, D, ["Flum South", "Flum Memo", "Flum Inland"])
    assert tm1.elements.get_element_names(D, D) == [
        "Flum North",
        "Flum East",
        "Flum West",
        "Flum Coast",
        "Flum Everything",
    ]
    assert tm1.elements.get_edges(D, D) == {
        ("Flum Coast", "Flum North"): 1,
        ("Flum Everything", "Flum Coast"): 1,
    }


@pytest.mark.xfail(strict=True, reason='server gap: POST ExecuteProcessWithReturn?$expand=* answers a run without errors as {"ProcessExecuteStatusCode": "CompletedSuccessfully"} with no ErrorLogFile; TM1py reads execution_summary["ErrorLogFile"] (null when there is none) and raises KeyError (ProcessService.py:397)')
def test_several_elements_are_deleted_by_a_process(tm1, flumpet):
    tm1.elements.delete_elements(D, D, ["Flum South", "Flum Memo"], use_ti=True)
    assert tm1.elements.get_element_names(D, D) == [
        "Flum North",
        "Flum East",
        "Flum West",
        "Flum Coast",
        "Flum Inland",
        "Flum Everything",
    ]
    assert ("Flum Coast", "Flum South") not in tm1.elements.get_edges(D, D)
    assert len(tm1.elements.get_edges(D, D)) == 5


def test_names_with_characters_that_mean_something_in_an_address(tm1, flumpet):
    odd = ["Flum O'Hara", "Flum 100%", "Flum A/B", "Flum #1", "Flum this&that", "Flum why?", "Flum [x]", "Flum a+b"]
    for name in odd:
        assert tm1.elements.create(D, D, Element(name, "Numeric")).status_code == 201, name
    assert tm1.elements.get_element_names(D, D) == NAMES + odd
    for name in odd:
        assert tm1.elements.exists(D, D, name), name
        assert tm1.elements.get(D, D, name).name == name
    hierarchy = tm1.hierarchies.get(D, D)
    for name in odd:
        hierarchy.add_edge("Flum Coast", name, 1)
    tm1.hierarchies.update(hierarchy)
    for name in odd:
        assert tm1.elements.get_parents(D, D, name) == ["Flum Coast"], name
        assert tm1.elements.delete(D, D, name).status_code == 204, name
    assert tm1.elements.get_element_names(D, D) == NAMES
    assert tm1.elements.get_edges(D, D) == EDGES


def test_a_set_of_elements_is_asked_for_with_mdx(tm1, flumpet):
    names = tm1.elements.execute_set_mdx_element_names
    assert names("{TM1FILTERBYLEVEL({TM1SUBSETALL([Flumpet].[Flumpet])}, 0)}") == [
        "Flum North",
        "Flum South",
        "Flum East",
        "Flum West",
        "Flum Memo",
    ]
    assert names("{[Flumpet].[Flumpet].[Flum Inland].Children}") == ["Flum East", "Flum West"]
    assert names("{[Flumpet].[Flumpet].[Flum Coast], [Flumpet].[Flumpet].[flummemo]}") == ["Flum Coast", "Flum Memo"]
    assert names("{}") == []

    # With what TM1py asks for by default: the weight, the parent, the type and level.
    members = tm1.elements.execute_set_mdx(
        "{[Flumpet].[Flumpet].[Flum Inland].Children}", parent_properties=["Name"]
    )
    assert members == [
        [
            {
                "Name": "Flum East",
                "Weight": 1,
                "Parent": {"Name": "Flum Inland"},
                "Element": {"Type": "Numeric", "Level": 0},
            }
        ],
        [
            {
                "Name": "Flum West",
                "Weight": -1,
                "Parent": {"Name": "Flum Inland"},
                "Element": {"Type": "Numeric", "Level": 0},
            }
        ],
    ]
    # A root has no parent.
    root = tm1.elements.execute_set_mdx(
        "{[Flumpet].[Flumpet].[Flum Everything]}", member_properties=["Name"], parent_properties=["Name"]
    )
    assert root == [[{"Name": "Flum Everything", "Parent": None, "Element": {"Type": "Consolidated", "Level": 2}}]]
    # Only the first two of the set.
    first = tm1.elements.execute_set_mdx(
        "{TM1FILTERBYLEVEL({TM1SUBSETALL([Flumpet].[Flumpet])}, 0)}",
        top_records=2,
        member_properties=["Name"],
        parent_properties=None,
        element_properties=None,
    )
    assert first == [[{"Name": "Flum North"}], [{"Name": "Flum South"}]]


def test_the_names_an_element_goes_by_without_an_alias(tm1, flumpet):
    every = tm1.elements.get_all_element_identifiers(D, D)
    assert len(every) == 8
    for name in NAMES:
        assert name in every
    leaves = tm1.elements.get_all_leaf_element_identifiers(D, D)
    assert len(leaves) == 5
    for name in ["Flum North", "Flum South", "Flum East", "Flum West", "Flum Memo"]:
        assert name in leaves
    assert "Flum Coast" not in leaves
    one = tm1.elements.get_element_identifiers(D, D, ["Flum Coast"])
    assert len(one) == 1 and "Flum Coast" in one
    some = tm1.elements.get_element_identifiers(D, D, "{[Flumpet].[Flumpet].[Flum North], [Flumpet].[Flumpet].[Flum Coast]}")
    assert len(some) == 2 and "Flum North" in some and "Flum Coast" in some


@pytest.mark.xfail(
    strict=True,
    reason="NOT ESTABLISHED whether this is a server gap: for a hierarchy without an alias, get_element_identifiers "
    "with a list posts the members joined by commas and no braces as the set "
    "('[d].[h].[a],[d].[h].[b]', ElementService.py:945-955) to ExecuteMDXSetExpression; answered 400, code 501, "
    "'MDX syntax error: unexpected input at position 32'. Whether the reference server takes such a set was not checked.",
)
def test_the_names_of_a_list_of_elements_without_an_alias(tm1, flumpet):
    some = tm1.elements.get_element_identifiers(D, D, ["Flum North", "Flum Coast"])
    assert len(some) == 2 and "Flum North" in some and "Flum Coast" in some


def test_whether_an_element_is_a_parent_of_another(tm1, flumpet):
    assert tm1.elements.element_is_parent(D, D, "Flum Everything", "Flum Coast") is True
    assert tm1.elements.element_is_parent(D, D, "Flum Inland", "Flum West") is True
    assert tm1.elements.element_is_parent(D, D, "Flum Everything", "Flum North") is False
    assert tm1.elements.element_is_parent(D, D, "Flum Coast", "Flum East") is False
    assert tm1.elements.element_is_parent(D, D, "Flum Coast", "Flum Everything") is False


def ancestors(tm1, method):
    is_ancestor = tm1.elements.element_is_ancestor
    assert is_ancestor(D, D, "Flum Everything", "Flum North", method=method) is True
    assert is_ancestor(D, D, "Flum Everything", "Flum Inland", method=method) is True
    assert is_ancestor(D, D, "Flum Coast", "Flum East", method=method) is False
    assert is_ancestor(D, D, "Flum North", "Flum Everything", method=method) is False
    # An element that is not there is no descendant; a hierarchy that is not there is an error.
    assert is_ancestor(D, D, "Flum Everything", "Flum Nowhere", method=method) is False
    with pytest.raises(TM1pyException):
        is_ancestor(D, "Flum No Hierarchy", "Flum Everything", "Flum North", method=method)


@pytest.mark.parametrize("method", ["TM1DrillDownMember", "Descendants"])
def test_whether_an_element_is_an_ancestor_of_another(tm1, flumpet, method):
    ancestors(tm1, method)


@pytest.mark.xfail(strict=True, reason='server gap: POST ExecuteProcessWithReturn?$expand=* answers a run without errors as {"ProcessExecuteStatusCode": "CompletedSuccessfully"} with no ErrorLogFile; TM1py reads execution_summary["ErrorLogFile"] (null when there is none) and raises KeyError (ProcessService.py:397)')
@pytest.mark.parametrize("method", ["TI", None])
def test_whether_an_element_is_an_ancestor_of_another_asked_of_a_process(tm1, flumpet, method):
    # (What TM1py does for an administrator when no method is named.)
    ancestors(tm1, method)


def test_an_element_is_locked_and_unlocked(tm1, flumpet):
    assert tm1.elements.element_lock(D, D, "Flum North").status_code in (200, 204)
    assert tm1.elements.element_unlock(D, D, "Flum North").status_code in (200, 204)
