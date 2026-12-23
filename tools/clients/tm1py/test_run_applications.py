"""Application entries: the folders, references and documents a client keeps
under Contents('Applications').

The server has the folder and it is always empty (docs/rest-api.md, "File
manager"): nothing can be put into it. The first scenario is what a client
sees of that; the others are what TM1py does with applications on TM1, each
marked as not served. Everything they would make is named Yarble ... and is
removed again.
"""

import pytest
from TM1py.Exceptions import TM1pyRestException
from TM1py.Objects import Process
from TM1py.Objects.Application import (
    ApplicationTypes,
    CubeApplication,
    DimensionApplication,
    DocumentApplication,
    FolderApplication,
    LinkApplication,
    ProcessApplication,
)

FOLDER = "Yarble Reports"

NOT_SERVED = (
    "by design for now: Contents('Applications') is always empty and takes no entries "
    "(400 \"Only Document entries may be created in the Contents('Applications')/Contents collection.\", "
    "also for a document)"
)


@pytest.fixture
def apps(tm1, server):
    """The client; no Yarble entry is left when the scenario is done."""

    def sweep():
        for name in tm1.applications.get_all_public_root_names():
            if name.startswith("Yarble"):
                tm1.connection.DELETE(f"/Contents('Applications')/Contents('{name}')")
        if tm1.processes.exists("Yarble Proc"):
            tm1.processes.delete("Yarble Proc")

    sweep()
    yield tm1
    sweep()


def test_the_applications_folder_is_there_and_empty(apps):
    assert [name for name in apps.applications.get_all_public_root_names() if name.startswith("Yarble")] == []
    assert apps.applications.exists("", ApplicationTypes.FOLDER, FOLDER) is False
    assert apps.applications.exists("", ApplicationTypes.DOCUMENT, "Yarble Sheet") is False
    assert apps.applications.exists(FOLDER, ApplicationTypes.CUBE, "Yarble Cube Ref") is False
    with pytest.raises(TM1pyRestException) as missing:
        apps.applications.get_names(FOLDER)
    assert missing.value.status_code == 404


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=NOT_SERVED)
def test_folders_are_made_listed_renamed_and_deleted(apps):
    apps.applications.create(FolderApplication("", FOLDER))
    apps.applications.create(FolderApplication(FOLDER, "Yarble Monthly"))
    assert FOLDER in apps.applications.get_all_public_root_names()
    assert apps.applications.exists("", ApplicationTypes.FOLDER, FOLDER)
    assert apps.applications.get_names(FOLDER) == ["Yarble Monthly"]
    assert apps.applications.get(FOLDER, ApplicationTypes.FOLDER, "Yarble Monthly").name == "Yarble Monthly"
    apps.applications.rename(FOLDER, ApplicationTypes.FOLDER, "Yarble Monthly", "Yarble Yearly")
    assert apps.applications.get_names(FOLDER) == ["Yarble Yearly"]
    apps.applications.delete(FOLDER, ApplicationTypes.FOLDER, "Yarble Yearly")
    assert apps.applications.get_names(FOLDER) == []
    apps.applications.delete("", ApplicationTypes.FOLDER, FOLDER)
    assert not apps.applications.exists("", ApplicationTypes.FOLDER, FOLDER)


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=NOT_SERVED)
def test_references_to_objects_are_kept_in_a_folder(apps, server):
    apps.processes.create(Process(name="Yarble Proc", prolog_procedure="nX = 1;"))
    apps.applications.create(FolderApplication("", FOLDER))
    apps.applications.create(CubeApplication(FOLDER, "Yarble Cube Ref", server["cube"]))
    apps.applications.create(DimensionApplication(FOLDER, "Yarble Dimension Ref", server["dimensions"][0]))
    apps.applications.create(ProcessApplication(FOLDER, "Yarble Process Ref", "Yarble Proc"))
    apps.applications.create(LinkApplication(FOLDER, "Yarble Link", "http://yarble.invalid/page"))
    # (TM1 11 lists each entry with the ending of its kind.)
    assert sorted(apps.applications.get_names(FOLDER)) == [
        "Yarble Cube Ref.cube",
        "Yarble Dimension Ref.dimension",
        "Yarble Link.extr",
        "Yarble Process Ref.process",
    ]
    assert apps.applications.get(FOLDER, ApplicationTypes.CUBE, "Yarble Cube Ref").cube_name == server["cube"]
    dimension = apps.applications.get(FOLDER, ApplicationTypes.DIMENSION, "Yarble Dimension Ref")
    assert dimension.dimension_name == server["dimensions"][0]
    assert apps.applications.get(FOLDER, ApplicationTypes.PROCESS, "Yarble Process Ref").process_name == "Yarble Proc"
    assert apps.applications.get(FOLDER, ApplicationTypes.LINK, "Yarble Link").url == "http://yarble.invalid/page"
    assert apps.applications.exists(FOLDER, ApplicationTypes.CUBE, "Yarble Cube Ref")
    for kind, name in [
        (ApplicationTypes.CUBE, "Yarble Cube Ref"),
        (ApplicationTypes.DIMENSION, "Yarble Dimension Ref"),
        (ApplicationTypes.PROCESS, "Yarble Process Ref"),
        (ApplicationTypes.LINK, "Yarble Link"),
    ]:
        apps.applications.delete(FOLDER, kind, name)
    assert apps.applications.get_names(FOLDER) == []
    apps.applications.delete("", ApplicationTypes.FOLDER, FOLDER)


@pytest.mark.xfail(strict=True, raises=TM1pyRestException, reason=NOT_SERVED)
def test_a_document_is_kept_read_replaced_and_deleted(apps):
    first, second = b"PK\x03\x04 the first bytes of a Yarble sheet", b"PK\x03\x04 other bytes"
    apps.applications.create(DocumentApplication("", "Yarble Sheet", first))
    assert apps.applications.exists("", ApplicationTypes.DOCUMENT, "Yarble Sheet")
    read = apps.applications.get("", ApplicationTypes.DOCUMENT, "Yarble Sheet")
    assert read.content == first
    apps.applications.update(DocumentApplication("", "Yarble Sheet", second))
    assert apps.applications.get_document("", "Yarble Sheet").content == second
    apps.applications.update_or_create(DocumentApplication("", "Yarble Sheet", first))
    assert apps.applications.get_document("", "Yarble Sheet").content == first
    apps.applications.delete("", ApplicationTypes.DOCUMENT, "Yarble Sheet")
    assert not apps.applications.exists("", ApplicationTypes.DOCUMENT, "Yarble Sheet")


@pytest.mark.xfail(
    strict=True,
    raises=TM1pyRestException,
    reason="by design for now, as above; GET Contents('Applications')/PrivateContents is answered 405 "
    "'This resource does not take GET requests.'",
)
def test_a_user_keeps_entries_of_their_own(apps):
    assert [n for n in apps.applications.get_all_private_root_names() if n.startswith("Yarble")] == []
    apps.applications.create(FolderApplication("", "Yarble Mine"), private=True)
    assert "Yarble Mine" in apps.applications.get_all_private_root_names()
    assert "Yarble Mine" not in apps.applications.get_all_public_root_names()
    apps.applications.delete("", ApplicationTypes.FOLDER, "Yarble Mine", private=True)
    assert "Yarble Mine" not in apps.applications.get_all_private_root_names()
