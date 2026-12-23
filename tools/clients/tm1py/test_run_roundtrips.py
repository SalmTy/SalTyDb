"""What TM1py writes one way and reads back another: a user's type, an
attribute of a consolidated element, a text with a line break through a file,
the order of a dimension set by a process, a cell of a dimension that has no
hierarchy of its own name, several annotations at once.

Each of these was a call the server did not answer as TM1py needs; they were
found by running TM1py's own test suite (tools/clients/tm1py-suite.mjs).
Everything made here is named Vorn ... (dimensions and cubes) or Hesk ...
(users) and is removed by the scenario that made it.
"""

import pytest
from TM1py.Objects import Annotation, Cube, Dimension, Element, ElementAttribute, Hierarchy, User
from TM1py.Objects.User import UserType

ROWS, MEASURES, SOLE = "Vorn Rows", "Vorn Measures", "Vorn Sole"
CUBE, COPY, SOLE_CUBE = "Vorn Cube", "Vorn Copy", "Vorn Sole Cube"
SOLE_HIERARCHY = "Vorn Sides"
HESK = "Hesk Vorn"
# (Made up for these scenarios; the user exists for the length of one.)
PASSWORD = "hesk-Vorn-scenario-1"


def sweep(tm1):
    for cube in (CUBE, COPY, SOLE_CUBE):
        if tm1.cubes.exists(cube):
            tm1.cubes.delete(cube)
    for dimension in (ROWS, MEASURES, SOLE):
        if tm1.dimensions.exists(dimension):
            tm1.dimensions.delete(dimension)
    for user in tm1.security.get_all_user_names():
        if user.startswith("Hesk"):
            tm1.connection.DELETE(f"/Users('{user}')")


@pytest.fixture
def vorn(tm1):
    """Rows (a total of three leaves, entered out of order) by measures (a number and a text), twice."""
    sweep(tm1)
    rows = Hierarchy(ROWS, ROWS)
    rows.add_element("Vorn Total", "Consolidated")
    for name in ("Vorn C", "Vorn A", "Vorn B"):
        rows.add_element(name, "Numeric")
    rows.add_edge("Vorn Total", "Vorn C", 1)
    rows.add_edge("Vorn Total", "Vorn A", 1)
    measures = Hierarchy(MEASURES, MEASURES, elements=[Element("Vorn Amount", "Numeric"), Element("Vorn Note", "String")])
    tm1.dimensions.create(Dimension(ROWS, [rows]))
    tm1.dimensions.create(Dimension(MEASURES, [measures]))
    for cube in (CUBE, COPY):
        tm1.cubes.create(Cube(cube, [ROWS, MEASURES]))
    yield tm1
    sweep(tm1)


def test_a_users_type_is_read_back_as_it_was_set(tm1):
    sweep(tm1)
    try:
        tm1.security.create_user(User(name=HESK, groups=[], password=PASSWORD, user_type=UserType.DataAdmin))
        user = tm1.security.get_user(HESK)
        assert "DataAdmin" in user.groups
        assert user.user_type == UserType.DataAdmin

        user.user_type = UserType.SecurityAdmin
        tm1.security.update_user(user)
        user = tm1.security.get_user(HESK)
        assert {"DataAdmin", "SecurityAdmin"} <= set(user.groups)
        assert user.user_type == UserType.SecurityAdmin

        tm1.security.remove_user_from_group("SecurityAdmin", HESK)
        tm1.security.remove_user_from_group("DataAdmin", HESK)
        assert tm1.security.get_user(HESK).user_type == UserType.User
    finally:
        sweep(tm1)


def test_attributes_of_a_consolidated_element_are_written_through_a_cellset(vorn):
    tm1 = vorn
    tm1.elements.create_element_attribute(ROWS, ROWS, ElementAttribute("Vorn Rank", "Numeric"))
    tm1.elements.create_element_attribute(ROWS, ROWS, ElementAttribute("Vorn Label", "String"))
    cells = {
        ("Vorn Total", "Vorn Rank"): 3,
        ("Vorn Total", "Vorn Label"): "all of them",
        ("Vorn A", "Vorn Rank"): 2.5,
    }
    # (Without use_ti or use_blob: an MDX query and a PATCH of its cellset.)
    tm1.cells.write("}ElementAttributes_" + ROWS, cells)
    ranks = tm1.elements.get_attribute_of_elements(ROWS, ROWS, "Vorn Rank")
    assert (ranks["Vorn Total"], ranks["Vorn A"]) == (3, 2.5)
    assert tm1.elements.get_attribute_of_elements(ROWS, ROWS, "Vorn Label")["Vorn Total"] == "all of them"


def test_a_text_with_a_line_break_goes_through_a_file(vorn):
    tm1 = vorn
    texts = {"Vorn A": "one line", "Vorn B": "first line\nsecond line", "Vorn C": 'said "so",\n\nthen left'}
    # (Through REST: a text in the code of a process cannot hold a line break.)
    tm1.cells.write(CUBE, {(row, "Vorn Note"): text for row, text in texts.items()})
    tm1.cells.write(CUBE, {("Vorn A", "Vorn Amount"): 4.5})
    mdx = (
        f"SELECT {{[{MEASURES}].[{MEASURES}].Members}} ON 0, "
        f"{{TM1FILTERBYLEVEL({{TM1SUBSETALL([{ROWS}].[{ROWS}])}}, 0)}} ON 1 FROM [{CUBE}]"
    )
    file_name = tm1.cells.export_to_blob(mdx=mdx)
    tm1.cells.load_from_blob(file_name, cube_name=COPY)
    assert not tm1.files.exists(file_name)
    for row, text in texts.items():
        assert tm1.cells.get_value(COPY, f"{row},Vorn Note") == text
    assert tm1.cells.get_value(COPY, "Vorn A,Vorn Amount") == 4.5


def test_a_process_puts_a_dimension_in_order(vorn):
    tm1 = vorn
    assert tm1.elements.get_element_names(ROWS, ROWS) == ["Vorn Total", "Vorn C", "Vorn A", "Vorn B"]
    tm1.processes.execute_ti_code([f"HierarchySortOrder('{ROWS}', '{ROWS}', 'ByName', 'Ascending', 'ByName', 'Ascending');"])
    assert tm1.elements.get_element_names(ROWS, ROWS) == ["Vorn A", "Vorn B", "Vorn C", "Vorn Total"]
    assert list(tm1.elements.get_edges(ROWS, ROWS)) == [("Vorn Total", "Vorn A"), ("Vorn Total", "Vorn C")]
    tm1.processes.execute_ti_code([f"DimensionSortOrder('{ROWS}', 'ByName', 'Descending', 'ByName', 'Descending');"])
    assert tm1.elements.get_element_names(ROWS, ROWS) == ["Vorn Total", "Vorn C", "Vorn B", "Vorn A"]
    assert list(tm1.elements.get_edges(ROWS, ROWS)) == [("Vorn Total", "Vorn C"), ("Vorn Total", "Vorn A")]


def test_a_process_writes_where_a_dimension_has_no_hierarchy_of_its_name(vorn):
    tm1 = vorn
    sides = Hierarchy(SOLE_HIERARCHY, SOLE)
    sides.add_element("Vorn Both", "Consolidated")
    for name in ("Vorn Left", "Vorn Right"):
        sides.add_element(name, "Numeric")
        sides.add_edge("Vorn Both", name, 1)
    sides.add_element_attribute("Vorn Hand", "String")
    tm1.dimensions.create(Dimension(SOLE, [sides]))
    assert tm1.hierarchies.get_all_names(SOLE) == [SOLE_HIERARCHY]
    tm1.cubes.create(Cube(SOLE_CUBE, [SOLE, MEASURES]))
    tm1.processes.execute_ti_code(
        [
            f"CellPutS('sinister', '}}ElementAttributes_{SOLE}', '{SOLE_HIERARCHY}:Vorn Left', 'Vorn Hand');",
            f"CellPutN(6, '{SOLE_CUBE}', '{SOLE_HIERARCHY}:Vorn Right', 'Vorn Amount');",
            f"CellPutN(CellGetN('{SOLE_CUBE}', '{SOLE_HIERARCHY}:Vorn Both', 'Vorn Amount') * 2, "
            f"'{SOLE_CUBE}', '{SOLE_HIERARCHY}:Vorn Left', 'Vorn Amount');",
        ]
    )
    assert tm1.elements.get_attribute_of_elements(SOLE, SOLE_HIERARCHY, "Vorn Hand")["Vorn Left"] == "sinister"
    mdx = (
        f"SELECT {{[{SOLE}].[{SOLE_HIERARCHY}].Members}} ON 0 FROM [{SOLE_CUBE}] "
        f"WHERE ([{MEASURES}].[{MEASURES}].[Vorn Amount])"
    )
    assert tm1.cells.execute_mdx_values(mdx) == [18, 12, 6]


def test_several_annotations_are_made_at_once(vorn):
    tm1 = vorn
    notes = [
        Annotation(comment_value=text, object_name=CUBE, dimensional_context=[row, "Vorn Amount"])
        for row, text in (("Vorn A", "checked"), ("Vorn B", "to be asked about"))
    ]
    assert tm1.cubes.annotations.create_many(notes).status_code == 201
    made = tm1.cubes.annotations.get_all(CUBE)
    assert sorted(note.comment_value for note in made) == ["checked", "to be asked about"]
    assert len({note.id for note in made}) == 2
