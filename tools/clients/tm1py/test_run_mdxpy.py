"""mdxpy: every set function it builds, and the query builder, executed.

Each scenario builds the MDX with mdxpy, as a TM1py user does, sends it and
compares what comes back with the answer worked out by hand from the model
below. mdxpy writes names in lower case and without spaces
(`[thrennicgauge].[tally]`): the server has to find them so.

The model (made here, removed at the end):

    Thrennic                       Tally   Note          Tier     Rank  Twin
      Thrennic Total   (level 2)
        Thrennic North (level 1)
          Ozzick                      10    red apple     Gold       3   Rivvet
          Pindrop                    40    green pear    Silver     1   Quarn
        Thrennic South (level 1)
          Quarn                      30    Red plum      Amber      4
          Rivvet                     25                  Bronze     2
      Umbrix            (a leaf under nothing, no value)

    cube Thrennic Ledger (Thrennic, Thrennic Gauge: Tally, Note)
    subset Thrennic Picks: Quarn, Ozzick
"""

import pytest
from mdxpy import CalculatedMember, DimensionProperty, MdxBuilder, MdxHierarchySet, MdxTuple, Member, Order
from mdxpy.mdx import DescFlag, MdxLevelExpression, MdxSet
from TM1py.Objects import Cube, Dimension, Element, ElementAttribute, Hierarchy, Subset

from conftest import connect

DIM = "Thrennic"
GAUGE = "Thrennic Gauge"
CUBE = "Thrennic Ledger"
PICKS = "Thrennic Picks"

TOTAL, NORTH, SOUTH = "Thrennic Total", "Thrennic North", "Thrennic South"
EVERYTHING = [TOTAL, NORTH, "Ozzick", "Pindrop", SOUTH, "Quarn", "Rivvet", "Umbrix"]
LEAVES = ["Ozzick", "Pindrop", "Quarn", "Rivvet", "Umbrix"]
UNDER_TOTAL = [TOTAL, NORTH, "Ozzick", "Pindrop", SOUTH, "Quarn", "Rivvet"]


def m(name):
    return Member.of(DIM, DIM, name)


def these(*names):
    return MdxHierarchySet.members([m(name) for name in names])


FOUR = these("Ozzick", "Pindrop", "Quarn", "Rivvet")
TALLY = MdxTuple.of(Member.of(GAUGE, GAUGE, "Tally"))
NOTE = MdxTuple.of(Member.of(GAUGE, GAUGE, "Note"))


@pytest.fixture(scope="module")
def model(server):
    tm1 = connect(server)

    def remove():
        if tm1.cubes.exists(CUBE):
            tm1.cubes.delete(CUBE)
        for dimension in (DIM, GAUGE):
            if tm1.dimensions.exists(dimension):
                tm1.dimensions.delete(dimension)

    remove()
    try:
        hierarchy = Hierarchy(
            name=DIM,
            dimension_name=DIM,
            elements=[Element(name, "Consolidated" if name in (TOTAL, NORTH, SOUTH) else "Numeric") for name in EVERYTHING],
            element_attributes=[
                ElementAttribute("Tier", "String"),
                ElementAttribute("Rank", "Numeric"),
                ElementAttribute("Twin", "String"),
            ],
            edges={
                (TOTAL, NORTH): 1,
                (TOTAL, SOUTH): 1,
                (NORTH, "Ozzick"): 1,
                (NORTH, "Pindrop"): 1,
                (SOUTH, "Quarn"): 1,
                (SOUTH, "Rivvet"): 1,
            },
        )
        tm1.dimensions.create(Dimension(DIM, [hierarchy]))
        tm1.dimensions.create(
            Dimension(GAUGE, [Hierarchy(GAUGE, GAUGE, [Element("Tally", "Numeric"), Element("Note", "String")])])
        )
        tm1.cubes.create(Cube(CUBE, [DIM, GAUGE]))
        tm1.subsets.create(Subset(PICKS, DIM, DIM, elements=["Quarn", "Ozzick"]), private=False)
        # (Everything is put in by a process, so that these scenarios depend
        # on one way of writing only.)
        lines = []
        for name, tally, note, tier, rank, twin in [
            ("Ozzick", 10, "red apple", "Gold", 3, "Rivvet"),
            ("Pindrop", 40, "green pear", "Silver", 1, "Quarn"),
            ("Quarn", 30, "Red plum", "Amber", 4, ""),
            ("Rivvet", 25, "", "Bronze", 2, ""),
        ]:
            lines.append(f"CellPutN({tally}, '{CUBE}', '{name}', 'Tally');")
            if note:
                lines.append(f"CellPutS('{note}', '{CUBE}', '{name}', 'Note');")
            lines.append(f"AttrPutS('{tier}', '{DIM}', '{name}', 'Tier');")
            lines.append(f"AttrPutN({rank}, '{DIM}', '{name}', 'Rank');")
            if twin:
                lines.append(f"AttrPutS('{twin}', '{DIM}', '{name}', 'Twin');")
        tm1.processes.execute_ti_code(lines)
        yield tm1
    finally:
        try:
            remove()
        finally:
            tm1.logout()


def names(tm1, mdx_set):
    """The names of the elements a set gives, in its order."""
    return tm1.elements.execute_set_mdx_element_names(mdx_set.to_mdx())


def test_the_model_holds_what_the_scenarios_work_from(model):
    assert model.cells.get_value(CUBE, "Ozzick,Tally") == 10
    assert model.cells.get_value(CUBE, f"{NORTH},Tally") == 50
    assert model.cells.get_value(CUBE, f"{SOUTH},Tally") == 55
    assert model.cells.get_value(CUBE, f"{TOTAL},Tally") == 105
    assert model.cells.get_value(CUBE, "Quarn,Note") == "Red plum"
    assert model.elements.get_attribute_of_elements(DIM, DIM, "Tier") == {
        "Ozzick": "Gold",
        "Pindrop": "Silver",
        "Quarn": "Amber",
        "Rivvet": "Bronze",
    }


# One line for each set function: what is built, and the elements it gives.
SETS = {
    "tm1_subset_all": (lambda: MdxHierarchySet.tm1_subset_all(DIM, DIM), EVERYTHING),
    "tm1_subset_all, hierarchy not named": (lambda: MdxHierarchySet.tm1_subset_all(DIM), EVERYTHING),
    "all_members": (lambda: MdxHierarchySet.all_members(DIM, DIM), EVERYTHING),
    "tm1_subset_to_set": (lambda: MdxHierarchySet.tm1_subset_to_set(DIM, DIM, PICKS), ["Quarn", "Ozzick"]),
    "tm1_dimension_subset_to_set": (lambda: MdxHierarchySet.tm1_dimension_subset_to_set(DIM, PICKS), ["Quarn", "Ozzick"]),
    "all_consolidations": (lambda: MdxHierarchySet.all_consolidations(DIM, DIM), [TOTAL, NORTH, SOUTH]),
    "all_leaves": (lambda: MdxHierarchySet.all_leaves(DIM, DIM), LEAVES),
    "default_member": (lambda: MdxHierarchySet.default_member(DIM, DIM), [TOTAL]),
    "member": (lambda: MdxHierarchySet.member(m("Quarn")), ["Quarn"]),
    "member, by its unique name": (lambda: MdxHierarchySet.member(f"[{DIM}].[{DIM}].[Quarn]"), ["Quarn"]),
    "members": (lambda: these("Rivvet", "Ozzick"), ["Rivvet", "Ozzick"]),
    "parent": (lambda: MdxHierarchySet.parent(m("Ozzick")), [NORTH]),
    "first_child": (lambda: MdxHierarchySet.first_child(m(NORTH)), ["Ozzick"]),
    "last_child": (lambda: MdxHierarchySet.last_child(m(NORTH)), ["Pindrop"]),
    "children": (lambda: MdxHierarchySet.children(m(SOUTH)), ["Quarn", "Rivvet"]),
    "ancestors": (lambda: MdxHierarchySet.ancestors(m("Quarn")), [SOUTH, TOTAL]),
    "ancestor, one up": (lambda: MdxHierarchySet.ancestor(m("Quarn"), 1), [SOUTH]),
    "ancestor, two up": (lambda: MdxHierarchySet.ancestor(m("Quarn"), 2), [TOTAL]),
    "drill_down_level, once": (lambda: MdxHierarchySet.drill_down_level(m(TOTAL), 1), [TOTAL, NORTH, SOUTH]),
    "drill_down_level, twice": (lambda: MdxHierarchySet.drill_down_level(m(TOTAL), 2), UNDER_TOTAL),
    "descendants": (lambda: MdxHierarchySet.descendants(m(TOTAL)), UNDER_TOTAL),
    "descendants, one step down": (lambda: MdxHierarchySet.descendants(m(TOTAL), 1), [NORTH, SOUTH]),
    "descendants, two steps down": (
        lambda: MdxHierarchySet.descendants(m(TOTAL), 2),
        ["Ozzick", "Pindrop", "Quarn", "Rivvet"],
    ),
    "descendants, SELF_AND_BEFORE": (
        lambda: MdxHierarchySet.descendants(m(TOTAL), 1, DescFlag.SELF_AND_BEFORE),
        [TOTAL, NORTH, SOUTH],
    ),
    "descendants, AFTER": (
        lambda: MdxHierarchySet.descendants(m(TOTAL), 1, DescFlag.AFTER),
        ["Ozzick", "Pindrop", "Quarn", "Rivvet"],
    ),
    "descendants, BEFORE": (lambda: MdxHierarchySet.descendants(m(TOTAL), 1, DescFlag.BEFORE), [TOTAL]),
    "descendants, SELF_AND_AFTER": (
        lambda: MdxHierarchySet.descendants(m(TOTAL), 1, DescFlag.SELF_AND_AFTER),
        [NORTH, "Ozzick", "Pindrop", SOUTH, "Quarn", "Rivvet"],
    ),
    "descendants, BEFORE_AND_AFTER": (
        lambda: MdxHierarchySet.descendants(m(TOTAL), 1, DescFlag.BEFORE_AND_AFTER),
        [TOTAL, "Ozzick", "Pindrop", "Quarn", "Rivvet"],
    ),
    "descendants, SELF_BEFORE_AFTER": (
        lambda: MdxHierarchySet.descendants(m(TOTAL), 1, DescFlag.SELF_BEFORE_AFTER),
        UNDER_TOTAL,
    ),
    "descendants, LEAVES": (
        lambda: MdxHierarchySet.descendants(m(TOTAL), 2, DescFlag.LEAVES),
        ["Ozzick", "Pindrop", "Quarn", "Rivvet"],
    ),
    "descendants, down to the level of a member": (
        lambda: MdxHierarchySet.descendants(m(TOTAL), MdxLevelExpression.member_level(m(NORTH))),
        [NORTH, SOUTH],
    ),
    "from_str": (
        lambda: MdxHierarchySet.from_str(DIM, DIM, f"{{[{DIM}].[{DIM}].[Umbrix],[{DIM}].[{DIM}].[Ozzick]}}"),
        ["Umbrix", "Ozzick"],
    ),
    "range": (lambda: MdxHierarchySet.range(m("Ozzick"), m("Quarn")), ["Ozzick", "Pindrop", "Quarn"]),
    "unions": (
        lambda: MdxHierarchySet.unions([these("Ozzick", "Pindrop"), these("Pindrop", "Quarn"), these("Umbrix")]),
        ["Ozzick", "Pindrop", "Quarn", "Umbrix"],
    ),
    "unions, duplicates kept": (
        lambda: MdxHierarchySet.unions([these("Ozzick", "Pindrop"), these("Pindrop", "Quarn")], allow_duplicates=True),
        ["Ozzick", "Pindrop", "Pindrop", "Quarn"],
    ),
    "filter_by_attribute, a text": (
        lambda: MdxHierarchySet.all_leaves(DIM, DIM).filter_by_attribute("Tier", ["Gold"]),
        ["Ozzick"],
    ),
    "filter_by_attribute, one of two texts": (
        lambda: MdxHierarchySet.all_leaves(DIM, DIM).filter_by_attribute("Tier", ["Gold", "Bronze"]),
        ["Ozzick", "Rivvet"],
    ),
    "filter_by_attribute, a number": (
        lambda: MdxHierarchySet.all_leaves(DIM, DIM).filter_by_attribute("Rank", [4]),
        ["Quarn"],
    ),
    "filter_by_attribute, more than a number": (
        lambda: MdxHierarchySet.all_leaves(DIM, DIM).filter_by_attribute("Rank", [2], operator=">"),
        ["Ozzick", "Quarn"],
    ),
    "filter_by_pattern, an end": (
        lambda: MdxHierarchySet.tm1_subset_all(DIM, DIM).filter_by_pattern("*vet"),
        ["Rivvet"],
    ),
    "filter_by_pattern, a start": (
        lambda: MdxHierarchySet.tm1_subset_all(DIM, DIM).filter_by_pattern("thrennic*"),
        [TOTAL, NORTH, SOUTH],
    ),
    "filter_by_level": (lambda: MdxHierarchySet.tm1_subset_all(DIM, DIM).filter_by_level(1), [NORTH, SOUTH]),
    "filter_by_level, the leaves": (lambda: MdxHierarchySet.tm1_subset_all(DIM, DIM).filter_by_level(0), LEAVES),
    "filter_by_element_type, numeric": (
        lambda: MdxHierarchySet.tm1_subset_all(DIM, DIM).filter_by_element_type("Numeric"),
        LEAVES,
    ),
    "filter_by_element_type, consolidated": (
        lambda: MdxHierarchySet.tm1_subset_all(DIM, DIM).filter_by_element_type("Consolidated"),
        [TOTAL, NORTH, SOUTH],
    ),
    "filter_by_element_type, text in another dimension": (
        lambda: MdxHierarchySet.tm1_subset_all(GAUGE, GAUGE).filter_by_element_type("String"),
        ["Note"],
    ),
    "filter_by_cell_value, a number": (
        lambda: MdxHierarchySet.all_leaves(DIM, DIM).filter_by_cell_value(CUBE, TALLY, ">", 25),
        ["Pindrop", "Quarn"],
    ),
    "filter_by_cell_value, a consolidated number": (
        lambda: MdxHierarchySet.all_consolidations(DIM, DIM).filter_by_cell_value(CUBE, TALLY, "=", 55),
        [SOUTH],
    ),
    "filter_by_cell_value, a text": (
        lambda: MdxHierarchySet.all_leaves(DIM, DIM).filter_by_cell_value(CUBE, NOTE, "=", "green pear"),
        ["Pindrop"],
    ),
    "filter_by_instr": (
        lambda: MdxHierarchySet.all_leaves(DIM, DIM).filter_by_instr(CUBE, NOTE, "RED"),
        ["Ozzick", "Quarn"],
    ),
    "filter_by_instr, case kept": (
        lambda: MdxHierarchySet.all_leaves(DIM, DIM).filter_by_instr(CUBE, NOTE, "Red", case_insensitive=False),
        ["Quarn"],
    ),
    "tm1_sort": (lambda: these("Rivvet", "Ozzick", "Quarn").tm1_sort(), ["Ozzick", "Quarn", "Rivvet"]),
    "tm1_sort, descending": (
        lambda: these("Rivvet", "Ozzick", "Quarn").tm1_sort(ascending=False),
        ["Rivvet", "Quarn", "Ozzick"],
    ),
    "hierarchize": (lambda: these("Rivvet", NORTH, TOTAL, "Ozzick").hierarchize(), [TOTAL, NORTH, "Ozzick", "Rivvet"]),
    "head": (lambda: MdxHierarchySet.tm1_subset_all(DIM, DIM).head(2), [TOTAL, NORTH]),
    "tail": (lambda: MdxHierarchySet.tm1_subset_all(DIM, DIM).tail(2), ["Rivvet", "Umbrix"]),
    "subset": (lambda: MdxHierarchySet.tm1_subset_all(DIM, DIM).subset(2, 3), ["Ozzick", "Pindrop", SOUTH]),
    "top_count": (lambda: FOUR.top_count(CUBE, TALLY, 2), ["Pindrop", "Quarn"]),
    "bottom_count": (lambda: FOUR.bottom_count(CUBE, TALLY, 2), ["Ozzick", "Rivvet"]),
    "union": (lambda: these("Ozzick", "Pindrop").union(these("Pindrop", "Quarn")), ["Ozzick", "Pindrop", "Quarn"]),
    "union, duplicates kept": (
        lambda: these("Ozzick", "Pindrop").union(these("Pindrop", "Quarn"), allow_duplicates=True),
        ["Ozzick", "Pindrop", "Pindrop", "Quarn"],
    ),
    "intersect": (lambda: these("Ozzick", "Pindrop").intersect(these("Pindrop", "Quarn")), ["Pindrop"]),
    "except_": (lambda: these("Ozzick", "Pindrop").except_(these("Pindrop", "Quarn")), ["Ozzick"]),
    "order, BASC": (lambda: FOUR.order(CUBE, TALLY), ["Ozzick", "Rivvet", "Quarn", "Pindrop"]),
    "order, BDESC": (lambda: FOUR.order(CUBE, TALLY, Order.BDESC), ["Pindrop", "Quarn", "Rivvet", "Ozzick"]),
    "order, ASC among the children of one": (
        lambda: MdxHierarchySet.children(m(SOUTH)).order(CUBE, TALLY, "ASC"),
        ["Rivvet", "Quarn"],
    ),
    "order, DESC among the children of one": (
        lambda: MdxHierarchySet.children(m(NORTH)).order(CUBE, TALLY, "DESC"),
        ["Pindrop", "Ozzick"],
    ),
    "order_by_attribute": (lambda: FOUR.order_by_attribute("Tier"), ["Quarn", "Rivvet", "Ozzick", "Pindrop"]),
    "order_by_attribute, BDESC": (
        lambda: FOUR.order_by_attribute("Tier", Order.BDESC),
        ["Pindrop", "Ozzick", "Rivvet", "Quarn"],
    ),
    "generate_attribute_to_member": (
        lambda: these("Ozzick", "Pindrop").generate_attribute_to_member("Twin", DIM, DIM),
        ["Rivvet", "Quarn"],
    ),
    "tm1_drill_down_member, all, to the bottom": (
        lambda: these(TOTAL).tm1_drill_down_member(),
        UNDER_TOTAL,
    ),
    "tm1_drill_down_member, all, one step": (
        lambda: these(TOTAL).tm1_drill_down_member(recursive=False),
        [TOTAL, NORTH, SOUTH],
    ),
    "tm1_drill_down_member, one of the set": (
        lambda: these(TOTAL, NORTH, SOUTH).tm1_drill_down_member(other_set=these(NORTH), recursive=False),
        [TOTAL, NORTH, "Ozzick", "Pindrop", SOUTH],
    ),
    "functions one inside another": (
        lambda: MdxHierarchySet.tm1_subset_all(DIM, DIM)
        .filter_by_level(0)
        .filter_by_cell_value(CUBE, TALLY, ">", 0)
        .order(CUBE, TALLY, Order.BDESC)
        .head(3)
        .tm1_sort(),
        ["Pindrop", "Quarn", "Rivvet"],
    ),
}

# What the server does not answer as worked out above: see the report of the
# run. Each is a difference from what a TM1py user is given by TM1.
GAPS = {
    "ancestors": "the server refuses the member function .ANCESTORS that mdxpy writes "
    "(400 'MDX error: use Ancestors(member, level)')",
}


@pytest.mark.parametrize("function", list(SETS))
def test_a_set_function_gives_the_elements_worked_out_by_hand(model, function, request):
    if function in GAPS:
        request.applymarker(pytest.mark.xfail(strict=True, reason=GAPS[function]))
    build, expected = SETS[function]
    assert names(model, build()) == expected


def test_a_level_is_named_by_its_number(model):
    # (The levels of MDX are counted from the top: the total is on level 0.)
    by_number = MdxHierarchySet.descendants(m(TOTAL), MdxLevelExpression.level_number(1, DIM, DIM))
    assert by_number.to_mdx() == "{DESCENDANTS([thrennic].[thrennic].[thrennictotal], [thrennic].[thrennic].LEVELS(1))}"
    assert names(model, by_number) == [NORTH, SOUTH]
    leaves = MdxHierarchySet.descendants(m(TOTAL), MdxLevelExpression.level_number(2, DIM, DIM))
    assert names(model, leaves) == ["Ozzick", "Pindrop", "Quarn", "Rivvet"]


@pytest.mark.xfail(
    strict=True,
    reason="LEVELS('level001'), a level by its name, is answered as level 0 (the total alone), with no error",
)
def test_a_level_is_named_by_its_name(model):
    assert model.elements.get_level_names(DIM, DIM) == ["level002", "level001", "level000"]
    by_name = MdxHierarchySet.descendants(m(TOTAL), MdxLevelExpression.level_name("level001", DIM, DIM))
    assert by_name.to_mdx() == (
        "{DESCENDANTS([thrennic].[thrennic].[thrennictotal], [thrennic].[thrennic].LEVELS('level001'))}"
    )
    assert names(model, by_name) == [NORTH, SOUTH]


def test_a_set_comes_back_with_the_properties_asked_for(model):
    mdx = MdxHierarchySet.children(m(NORTH)).to_mdx()
    assert mdx == "{[thrennic].[thrennic].[thrennicnorth].CHILDREN}"
    rows = model.elements.execute_set_mdx(
        mdx,
        member_properties=["Name", "Weight", "Attributes/Tier"],
        parent_properties=["Name"],
        element_properties=["Type", "Level"],
    )
    assert rows == [
        [
            {
                "Name": "Ozzick",
                "Weight": 1,
                "Attributes": {"Tier": "Gold"},
                "Parent": {"Name": NORTH},
                "Element": {"Type": "Numeric", "Level": 0},
            }
        ],
        [
            {
                "Name": "Pindrop",
                "Weight": 1,
                "Attributes": {"Tier": "Silver"},
                "Parent": {"Name": NORTH},
                "Element": {"Type": "Numeric", "Level": 0},
            }
        ],
    ]


def cells(tm1, builder, **more):
    """The values of a query, by the names of the elements of each cell."""
    answer = tm1.cells.execute_mdx(builder.to_mdx(**more), element_unique_names=False)
    return {key: cell["Value"] for key, cell in answer.items()}


def test_the_builder_puts_sets_on_rows_and_columns(model):
    builder = (
        MdxBuilder.from_cube(CUBE)
        .add_hierarchy_set_to_row_axis(MdxHierarchySet.children(m(NORTH)))
        .add_hierarchy_set_to_column_axis(MdxHierarchySet.member(Member.of(GAUGE, GAUGE, "Tally")))
    )
    assert builder.to_mdx() == (
        "SELECT\r\n"
        "{[thrennicgauge].[thrennicgauge].[tally]} DIMENSION PROPERTIES MEMBER_NAME ON 0,\r\n"
        "{[thrennic].[thrennic].[thrennicnorth].CHILDREN} DIMENSION PROPERTIES MEMBER_NAME ON 1\r\n"
        "FROM [thrennicledger]"
    )
    assert cells(model, builder) == {("Ozzick", "Tally"): 10, ("Pindrop", "Tally"): 40}


def test_the_builder_leaves_out_empty_rows(model):
    builder = (
        MdxBuilder.from_cube(CUBE)
        .rows_non_empty()
        .add_hierarchy_set_to_row_axis(MdxHierarchySet.all_leaves(DIM, DIM))
        .columns_non_empty()
        .add_hierarchy_set_to_column_axis(MdxHierarchySet.tm1_subset_all(GAUGE, GAUGE))
    )
    assert cells(model, builder) == {
        ("Ozzick", "Tally"): 10,
        ("Ozzick", "Note"): "red apple",
        ("Pindrop", "Tally"): 40,
        ("Pindrop", "Note"): "green pear",
        ("Quarn", "Tally"): 30,
        ("Quarn", "Note"): "Red plum",
        ("Rivvet", "Tally"): 25,
        ("Rivvet", "Note"): "",
    }


def test_the_builder_puts_tuples_on_an_axis_and_a_member_in_where(model):
    builder = (
        MdxBuilder.from_cube(CUBE)
        .add_member_tuple_to_columns(m(SOUTH))
        .add_member_tuple_to_columns(m("Umbrix"))
        .where(Member.of(GAUGE, GAUGE, "Tally"))
    )
    assert builder.to_mdx() == (
        "SELECT\r\n"
        "{([thrennic].[thrennic].[thrennicsouth]),([thrennic].[thrennic].[umbrix])} "
        "DIMENSION PROPERTIES MEMBER_NAME ON 0\r\n"
        "FROM [thrennicledger]\r\n"
        "WHERE ([thrennicgauge].[thrennicgauge].[tally])"
    )
    assert cells(model, builder) == {(SOUTH, "Tally"): 55, ("Umbrix", "Tally"): None}


def test_the_builder_cuts_an_axis_to_its_head_or_tail(model):
    builder = (
        MdxBuilder.from_cube(CUBE)
        .add_hierarchy_set_to_row_axis(FOUR)
        .add_member_tuple_to_columns(Member.of(GAUGE, GAUGE, "Tally"))
    )
    assert cells(model, builder, head_rows=1) == {("Ozzick", "Tally"): 10}
    assert cells(model, builder, tail_rows=2) == {("Quarn", "Tally"): 30, ("Rivvet", "Tally"): 25}
    assert cells(model, builder, skip_dimension_properties=True, head_rows=2, tail_rows=1) == {("Pindrop", "Tally"): 40}


def test_the_builder_crosses_two_sets_on_one_axis(model):
    crossed = MdxSet.cross_joins(
        [MdxHierarchySet.children(m(SOUTH)), MdxHierarchySet.tm1_subset_all(GAUGE, GAUGE)]
    )
    assert crossed.to_mdx() == (
        "{{[thrennic].[thrennic].[thrennicsouth].CHILDREN} * {TM1SUBSETALL([thrennicgauge].[thrennicgauge])}}"
    )
    builder = MdxBuilder.from_cube(CUBE).add_set_to_column_axis(crossed)
    assert cells(model, builder) == {
        ("Quarn", "Tally"): 30,
        ("Quarn", "Note"): "Red plum",
        ("Rivvet", "Tally"): 25,
        ("Rivvet", "Note"): "",
    }
    # Two sets added to one axis are crossed as well.
    twice = (
        MdxBuilder.from_cube(CUBE)
        .add_hierarchy_set_to_axis(0, MdxHierarchySet.children(m(SOUTH)))
        .add_hierarchy_set_to_axis(0, MdxHierarchySet.tm1_subset_all(GAUGE, GAUGE))
    )
    assert cells(model, twice) == cells(model, builder)


def test_the_builder_takes_a_set_of_tuples_and_a_union_of_them(model):
    first = MdxSet.tuples([MdxTuple.of(m("Ozzick"), Member.of(GAUGE, GAUGE, "Tally"))])
    second = MdxSet.tuples(
        [
            MdxTuple.of(m("Ozzick"), Member.of(GAUGE, GAUGE, "Tally")),
            MdxTuple.of(m("Quarn"), Member.of(GAUGE, GAUGE, "Note")),
        ]
    )
    assert cells(model, MdxBuilder.from_cube(CUBE).add_set_to_column_axis(second)) == {
        ("Ozzick", "Tally"): 10,
        ("Quarn", "Note"): "Red plum",
    }
    union = MdxSet.unions([first, second])
    assert cells(model, MdxBuilder.from_cube(CUBE).add_set_to_column_axis(union)) == {
        ("Ozzick", "Tally"): 10,
        ("Quarn", "Note"): "Red plum",
    }
    # With the duplicates kept there are three columns; the first two are the same cell.
    kept = MdxSet.unions([first, second], allow_duplicates=True)
    values = model.cells.execute_mdx_values(MdxBuilder.from_cube(CUBE).add_set_to_column_axis(kept).to_mdx())
    assert list(values) == [10, 10, "Red plum"]


def test_the_builder_skips_a_tuple_that_names_no_element(model):
    builder = (
        MdxBuilder.from_cube(CUBE)
        .tm1_ignore_bad_tuples()
        .add_member_tuple_to_columns(m("Ozzick"), Member.of(GAUGE, GAUGE, "Tally"))
        .add_member_tuple_to_columns(m("No Such Thrennic"), Member.of(GAUGE, GAUGE, "Tally"))
    )
    assert "TM1IGNORE_BADTUPLES " in builder.to_mdx()
    assert cells(model, builder) == {("Ozzick", "Tally"): 10}


def test_the_builder_takes_an_empty_set_on_an_axis(model):
    builder = MdxBuilder.from_cube(CUBE)
    builder.add_empty_set_to_axis(1)
    builder.add_member_tuple_to_columns(m("Ozzick"), Member.of(GAUGE, GAUGE, "Tally"))
    assert cells(model, builder) == {}


def test_the_builder_makes_calculated_members(model):
    builder = (
        MdxBuilder.from_cube(CUBE)
        .with_member(
            CalculatedMember.sum(GAUGE, GAUGE, "Thrennic Sum", CUBE, MdxHierarchySet.children(m(NORTH)), TALLY)
        )
        .with_member(
            CalculatedMember.avg(GAUGE, GAUGE, "Thrennic Mean", CUBE, MdxHierarchySet.children(m(SOUTH)), TALLY)
        )
        .with_member(
            CalculatedMember.lookup(
                GAUGE, GAUGE, "Thrennic Seen", CUBE, MdxTuple.of(m("Pindrop"), Member.of(GAUGE, GAUGE, "Tally"))
            )
        )
        .with_member(CalculatedMember(GAUGE, GAUGE, "Thrennic Twice", "[thrennicgauge].[thrennicgauge].[tally] * 2"))
        .add_hierarchy_set_to_row_axis(these("Ozzick", "Quarn"))
        .add_hierarchy_set_to_column_axis(
            MdxHierarchySet.members(
                [
                    Member.of(GAUGE, GAUGE, "Thrennic Sum"),
                    Member.of(GAUGE, GAUGE, "Thrennic Mean"),
                    Member.of(GAUGE, GAUGE, "Thrennic Seen"),
                    Member.of(GAUGE, GAUGE, "Thrennic Twice"),
                ]
            )
        )
    )
    values = model.cells.execute_mdx_values(builder.to_mdx())
    # Sum of the north (10 + 40), mean of the south ((30 + 25) / 2), Pindrop's
    # tally, twice the row's own tally: for Ozzick, then for Quarn.
    assert list(values) == [50, 27.5, 40, 20, 50, 27.5, 40, 60]


def test_the_builder_looks_an_attribute_up_in_a_calculated_member(model):
    builder = (
        MdxBuilder.from_cube(CUBE)
        .with_member(CalculatedMember.lookup_attribute(GAUGE, GAUGE, "Thrennic Rank", DIM, "Rank"))
        .add_hierarchy_set_to_row_axis(FOUR)
        .add_member_tuple_to_columns(Member.of(GAUGE, GAUGE, "Thrennic Rank"))
    )
    assert "MEMBER [thrennicgauge].[thrennicgauge].[thrennicrank] AS [}ELEMENTATTRIBUTES_thrennic]." in builder.to_mdx()
    assert list(model.cells.execute_mdx_values(builder.to_mdx())) == [3, 1, 4, 2]


def test_the_builder_asks_for_properties_of_the_members_of_an_axis(model):
    builder = (
        MdxBuilder.from_cube(CUBE)
        .add_hierarchy_set_to_row_axis(these("Ozzick", "Quarn"))
        .add_properties_to_row_axis(DimensionProperty.of(DIM, DIM, "Tier"), DimensionProperty.of(DIM, "Rank"))
        .add_member_tuple_to_columns(Member.of(GAUGE, GAUGE, "Tally"))
    )
    assert (
        "DIMENSION PROPERTIES [thrennic].[thrennic].[tier],[thrennic].[thrennic].[rank] ON 1" in builder.to_mdx()
    )
    # (The properties ride with the members of the axis; the values are the same.)
    assert cells(model, builder) == {("Ozzick", "Tally"): 10, ("Quarn", "Tally"): 30}
    rows = model.cells.execute_mdx_rows_and_values(builder.to_mdx(), element_unique_names=False)
    assert rows == {("Ozzick",): [10], ("Quarn",): [30]}
