"""Files (the blobs of TM1 11): create, read, size, update, stream, search,
delete; and a process that loads a file the client put there, and writes one
the client fetches.

Every file is named blorp_... and is deleted by the scenario that made it.
The model of the two process scenarios (made here, removed at the end): the
cube Blorp Bin over Blorp Who (Blorp Ann, Blorp Ben) and Blorp Gauge (Sum,
Rows).
"""

import io

import pytest
from TM1py.Exceptions import TM1pyRestException, TM1pyVersionException
from TM1py.Objects import Cube, Dimension, Element, Hierarchy, Process

WHO, GAUGE, CUBE = "Blorp Who", "Blorp Gauge", "Blorp Bin"


@pytest.fixture
def files(tm1):
    """The client; no blorp_ file is left when the scenario is done."""

    def sweep():
        for name in tm1.files.get_all_names():
            if name.startswith("blorp_"):
                tm1.files.delete(name)

    sweep()
    yield tm1
    sweep()


def test_a_file_is_created_read_and_deleted(files):
    content = b"alpha,1\r\nbeta,2\r\n"
    assert not files.files.exists("blorp_notes.txt")
    files.files.create("blorp_notes.txt", content)
    assert files.files.exists("blorp_notes.txt")
    assert "blorp_notes.txt" in files.files.get_all_names()
    assert files.files.get("blorp_notes.txt") == content
    assert files.files.get_size("blorp_notes.txt") == 17
    files.files.delete("blorp_notes.txt")
    assert not files.files.exists("blorp_notes.txt")
    assert "blorp_notes.txt" not in files.files.get_all_names()
    for call in (files.files.get, files.files.delete, files.files.get_size):
        with pytest.raises(TM1pyRestException) as missing:
            call("blorp_notes.txt")
        assert missing.value.status_code == 404


def test_a_file_is_updated(files):
    files.files.create("blorp_notes.txt", b"alpha,1\r\nbeta,2\r\n")
    files.files.update("blorp_notes.txt", b"gamma,3\r\n")
    assert files.files.get("blorp_notes.txt") == b"gamma,3\r\n"
    assert files.files.get_size("blorp_notes.txt") == 9
    # update_or_create: an existing one, then a new one.
    files.files.update_or_create("blorp_notes.txt", b"delta")
    files.files.update_or_create("blorp_more.txt", b"epsilon")
    assert files.files.get("blorp_notes.txt") == b"delta"
    assert files.files.get("blorp_more.txt") == b"epsilon"
    assert [name for name in files.files.get_all_names() if name.startswith("blorp_")] == [
        "blorp_more.txt",
        "blorp_notes.txt",
    ]


def test_every_byte_comes_back_as_it_went(files):
    every_byte = bytes(range(256))
    files.files.create("blorp_bytes.bin", io.BytesIO(every_byte))
    assert files.files.get("blorp_bytes.bin") == every_byte
    assert files.files.get_size("blorp_bytes.bin") == 256
    # A text that is not ASCII, as the bytes of its UTF-8 form (with a mark in front).
    text = "﻿grün;été;東京\r\n".encode("utf-8")
    files.files.create("blorp_text.csv", text)
    assert files.files.get("blorp_text.csv") == text
    files.files.create("blorp_empty.txt", b"")
    assert files.files.get("blorp_empty.txt") == b""
    assert files.files.get_size("blorp_empty.txt") == 0


def test_a_file_is_fetched_in_chunks(files):
    content = bytes(range(256)) * 40
    files.files.create("blorp_long.bin", content)
    assert files.files.get_size("blorp_long.bin") == 10240
    with files.files.get_stream("blorp_long.bin", chunk_size=4096) as chunks:
        pieces = list(chunks)
    assert [len(piece) for piece in pieces] == [4096, 4096, 2048]
    assert b"".join(pieces) == content


def test_a_file_is_sent_piece_by_piece(files):
    files.files.create("blorp_pieces.bin", iter([b"ab", b"cd", b"e"]), content_length=5)
    assert files.files.get("blorp_pieces.bin") == b"abcde"
    files.files.update("blorp_pieces.bin", iter([b"fgh", b"ij"]), content_length=5)
    assert files.files.get("blorp_pieces.bin") == b"fghij"


def test_folders_are_not_offered_to_a_server_of_version_11(files):
    # (TM1py's own check on the version the server gives: folders came with TM1 12.)
    with pytest.raises(TM1pyVersionException):
        files.files.create("blorp_folder/inside.txt", b"x")
    with pytest.raises(TM1pyVersionException):
        files.files.create_folder("blorp_folder")
    assert files.files.ti_file_name("blorp_notes.txt") == "blorp_notes.txt.blb"


@pytest.mark.xfail(
    strict=True,
    reason="GET Contents('Blobs')/Contents takes no notice of $filter (nor of $select and $top): "
    "every file comes back whatever is searched for",
)
def test_files_are_found_by_their_names(files):
    for name in ("blorp_notes.txt", "blorp_other.csv", "blorp_notes_old.txt"):
        files.files.create(name, b"x")
    assert files.files.search_string_in_name(name_startswith="BLORP_O") == ["blorp_other.csv"]
    assert files.files.search_string_in_name(name_contains="Notes") == ["blorp_notes.txt", "blorp_notes_old.txt"]
    assert files.files.search_string_in_name(name_contains=["notes", "old"]) == ["blorp_notes_old.txt"]
    assert files.files.search_string_in_name(name_contains=["other", "old"], name_contains_operator="or") == [
        "blorp_notes_old.txt",
        "blorp_other.csv",
    ]
    assert files.files.search_string_in_name(name_startswith="blorp_", name_contains="no such") == []


@pytest.fixture
def blorp_bin(files):
    def remove():
        for name in files.processes.get_all_names():
            if name.startswith("Blorp"):
                files.processes.delete(name)
        if files.cubes.exists(CUBE):
            files.cubes.delete(CUBE)
        for dimension in (WHO, GAUGE):
            if files.dimensions.exists(dimension):
                files.dimensions.delete(dimension)

    remove()
    files.dimensions.create(
        Dimension(WHO, [Hierarchy(WHO, WHO, [Element("Blorp Ann", "Numeric"), Element("Blorp Ben", "Numeric")])])
    )
    files.dimensions.create(
        Dimension(GAUGE, [Hierarchy(GAUGE, GAUGE, [Element("Sum", "Numeric"), Element("Rows", "Numeric")])])
    )
    files.cubes.create(Cube(CUBE, [WHO, GAUGE]))
    yield files
    remove()


def test_a_process_loads_a_file_the_client_put_there(blorp_bin):
    tm1 = blorp_bin
    tm1.files.create("blorp_feed.csv", b"who,amount\r\nBlorp Ann,5\r\nBlorp Ben,6.5\r\nBlorp Ann,7\r\n")
    name_for_process = tm1.files.ti_file_name("blorp_feed.csv")
    process = Process(
        name="Blorp Feed",
        datasource_type="ASCII",
        datasource_ascii_delimiter_char=",",
        datasource_ascii_header_records=1,
        datasource_data_source_name_for_server=name_for_process,
        datasource_data_source_name_for_client=name_for_process,
        data_procedure=(
            f"CellIncrementN(vAmount, '{CUBE}', vWho, 'Sum');\r\nCellIncrementN(1, '{CUBE}', vWho, 'Rows');"
        ),
    )
    process.add_variable("vWho", "String")
    process.add_variable("vAmount", "Numeric")
    tm1.processes.create(process)
    read = tm1.processes.get("Blorp Feed")
    assert (read.datasource_type, read.datasource_data_source_name_for_server) == ("ASCII", "blorp_feed.csv.blb")
    assert (read.datasource_ascii_delimiter_char, read.datasource_ascii_header_records) == (",", 1)

    tm1.processes.execute("Blorp Feed")
    # Ann: 5 + 7 in two rows; Ben: 6.5 in one.
    assert [tm1.cells.get_value(CUBE, f"{who},{gauge}") for who in ("Blorp Ann", "Blorp Ben") for gauge in ("Sum", "Rows")] == [
        12,
        2,
        6.5,
        1,
    ]


def test_the_client_fetches_a_file_a_process_wrote(blorp_bin):
    tm1 = blorp_bin
    tm1.processes.execute_ti_code(
        [
            "DatasourceASCIIQuoteCharacter = '';",
            "DatasourceASCIIDelimiter = ';';",
            "ASCIIOutput('blorp_out.csv.blb', 'one', NumberToString(2));",
            "ASCIIOutput('blorp_out.csv.blb', 'three', NumberToString(4.5));",
        ]
    )
    assert "blorp_out.csv" in tm1.files.get_all_names()
    assert tm1.files.get("blorp_out.csv") == b"one;2\r\nthree;4.5\r\n"
    assert tm1.files.get_size("blorp_out.csv") == 18
