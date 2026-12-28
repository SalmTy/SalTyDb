//! The transaction log, state by state: every kind of operation through a
//! segment; a record's fields at every size their encoding takes, the two
//! writers giving the bytes the reader's own type is written as; every
//! sequence of a few record shapes; a log cut at every byte and changed at
//! every byte; zeros at its end; segments of every header state; records
//! before and after a checkpoint across segment boundaries, with segments
//! missing; writes that fail at every place; the largest record; the
//! frames of spilled cells; and the cells' frame at its limits.
//!
//! What is read back is checked against what was written (an oracle of
//! the records whole in the file), never only for "no panic".

use super::*;
use crate::ops::{cell_frame, AddressedElement, CellWrite, LockTarget, NamedCells};
use crate::value::CellValue;

// ----- helpers -----

/// A record as the reader's own type is written: the bytes every writer
/// of the log has to give for it.
fn payload_of(r: &LogRecord) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::into_writer(r, &mut out).unwrap();
    out
}

/// A frame of the log around a payload.
fn frame_of(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend((payload.len() as u32).to_le_bytes());
    out.extend(crc32fast::hash(payload).to_le_bytes());
    out.extend(payload);
    out
}

fn header() -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    out.extend(VERSION.to_le_bytes());
    out
}

/// A segment of these records, and where each record's frame ends.
fn segment_of(records: &[LogRecord]) -> (Vec<u8>, Vec<usize>) {
    let mut out = header();
    let mut ends = Vec::new();
    for r in records {
        out.extend(frame_of(&payload_of(r)));
        ends.push(out.len());
    }
    (out, ends)
}

fn put_segment(dir: &Path, first_lsn: u64, bytes: &[u8]) -> PathBuf {
    let path = dir.join(segment_name(first_lsn));
    fs::write(&path, bytes).unwrap();
    path
}

/// Every record of the log after `after`, as recovery reads it.
fn read(dir: &Path, after: u64) -> Result<Vec<LogRecord>> {
    let mut out = Vec::new();
    replay(dir, after, |r| {
        out.push(r);
        Ok(())
    })?;
    Ok(out)
}

/// The records' bytes, to compare records (to the bit, numbers too).
fn bytes_of(records: &[LogRecord]) -> Vec<Vec<u8>> {
    records.iter().map(payload_of).collect()
}

/// The payloads of every frame of the log's segments, in order.
fn payloads_in(dir: &Path) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for (_, path) in list_segments(dir).unwrap() {
        let bytes = fs::read(&path).unwrap();
        let mut at = HEADER_LEN as usize;
        while at + 8 <= bytes.len() {
            let len = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
            out.push(bytes[at + 8..at + 8 + len].to_vec());
            at += 8 + len;
        }
        assert_eq!(at, bytes.len(), "{} ends with a whole frame", path.display());
    }
    out
}

/// Each segment that holds records is named after its first one.
fn check_segment_names(dir: &Path) {
    for (first, path) in list_segments(dir).unwrap() {
        let bytes = fs::read(&path).unwrap();
        if bytes.len() as u64 > HEADER_LEN {
            let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
            let r: LogRecord = ciborium::from_reader(&bytes[20..20 + len]).unwrap();
            assert_eq!(r.lsn, first, "{}", path.display());
        }
    }
}

/// Empties a folder used for one case after another (a folder made for
/// each of thousands of cases is most of their time).
fn clear(dir: &Path) {
    for entry in fs::read_dir(dir).unwrap() {
        fs::remove_file(entry.unwrap().path()).unwrap();
    }
}

fn damaged_beside(path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.damaged", path.display()))
}

fn op(n: &str) -> Op {
    Op::CreateDimension { name: n.into() }
}

/// A record of a fixed shape (no clock in it), for logs made by hand.
fn shaped(lsn: u64, shape: usize) -> LogRecord {
    let base = LogRecord::new(lsn, 1_700_000_000_000_000 + lsn, vec![op(&format!("d{lsn}"))], 0);
    match shape {
        0 => base,
        1 => LogRecord { user: Some("Zoë 東".into()), catalog_lsn: 300, ..base },
        2 => LogRecord { catalog_lsn: 70_000, depends: Some(5), user: Some("ana".into()), ..base },
        _ => LogRecord { ops: vec![op("a"), op("b"), op("c")], users: vec![(2, Some("bo".into())), (1, None)], ..base },
    }
}

const SMALL_SHAPES: usize = 4;

/// Every sequence of `len` shapes out of `shapes`.
fn sequences(shapes: usize, len: usize) -> Vec<Vec<usize>> {
    let mut out = vec![Vec::new()];
    for _ in 0..len {
        out = out
            .into_iter()
            .flat_map(|s| {
                (0..shapes).map(move |k| {
                    let mut s = s.clone();
                    s.push(k);
                    s
                })
            })
            .collect();
    }
    out
}

const UINT_SIZES: [u64; 10] = [0, 1, 23, 24, 255, 256, 65_535, 65_536, u32::MAX as u64, u32::MAX as u64 + 1];

// ----- every kind of operation -----

/// The kinds of operation, in their order in `Op`: a kind added to `Op`
/// fails to compile here until it is listed, and the test below then
/// fails until a sample of it is logged.
macro_rules! kinds {
    ($($v:ident),* $(,)?) => {
        const KINDS: &[&str] = &[$(stringify!($v)),*];
        fn kind(op: &Op) -> &'static str {
            match op {
                $(Op::$v { .. } => stringify!($v),)*
            }
        }
    };
}

kinds!(
    CreateDimension,
    CreateEmptyDimension,
    DeleteDimension,
    CreateHierarchy,
    DeleteHierarchy,
    AddElement,
    DeleteElement,
    DetachElement,
    ReleaseElements,
    SetHierarchyProperties,
    SortDimension,
    ReorderElements,
    PlaceElements,
    AddEdge,
    DeleteEdge,
    UpdateEdge,
    AddAttribute,
    PlaceAttribute,
    ReplaceHierarchy,
    CreateSubset,
    DeleteSubset,
    AddSubsetElements,
    RemoveSubsetElements,
    SetSubsetAll,
    DeleteAttribute,
    AddObjectAttribute,
    DeleteObjectAttribute,
    SetAttribute,
    CreateCube,
    DeleteCube,
    SetRules,
    CreateUser,
    UpdateUser,
    UserSignedIn,
    DeleteUser,
    SetUserGroups,
    CreateGroup,
    SetAnnotation,
    DeleteAnnotation,
    CreateSandbox,
    DeleteSandbox,
    SandboxWrite,
    DiscardSandbox,
    PublishSandbox,
    ShareSandbox,
    CopySandbox,
    CreatePrivateView,
    DeletePrivateView,
    PatchPrivateView,
    CreatePrivateSubset,
    DeletePrivateSubset,
    AddPrivateSubsetElements,
    RemovePrivateSubsetElements,
    SetHolds,
    DeleteGroup,
    CreateView,
    DeleteView,
    PatchView,
    SetProcess,
    DeleteProcess,
    PatchProcess,
    SetChore,
    PatchChore,
    DeleteChore,
    AssignShard,
    SetClusterMembership,
    MoveCube,
    SetLock,
    WriteCells,
    IncrementCells,
    SpilledCells,
    ReserveData,
    PrepareTx,
    CommitTx,
    AbortTx,
    DecideTx,
    AckTx,
    ReleaseData,
    ClearCube,
    CreateApiToken,
    DeleteApiToken,
    OldValues,
    Addressed,
);

/// A sample of every kind of operation that is logged (all but
/// `PublishSandbox`, which never is), some kinds more than once (options
/// given and not, nested operations), names of every sort of text.
pub(crate) fn samples() -> Vec<Op> {
    use crate::dimension::{AttrValue, AttributeKind, ElementType};
    use crate::view::{SubsetRef, View, ViewAxis, ViewKind, ViewPatch, ViewTitle};
    let s = |t: &str| t.to_string();
    let cells = vec![
        CellWrite { coords: vec![0, 1, 2], value: CellValue::Number(1.5) },
        CellWrite { coords: vec![1 << 28, u32::MAX, 3], value: CellValue::Number(-0.0) },
        CellWrite { coords: vec![7, 7, 7], value: CellValue::String("a note é".into()) },
    ];
    let meant = vec![vec![AddressedElement {
        id: 4,
        name: s("North"),
        element_type: ElementType::Consolidated,
        hierarchy: Some(s("Regions")),
    }]];
    let axis = |d: &str, subset: SubsetRef| ViewAxis { dimension: s(d), hierarchy: s(d), subset };
    let native = View {
        name: s("Native view"),
        kind: ViewKind::Native(crate::view::NativeView {
            columns: vec![axis("Month", SubsetRef::Named(s("All")))],
            rows: vec![axis("Account", SubsetRef::Elements(vec![s("a"), s("b")]))],
            titles: vec![ViewTitle {
                axis: axis("Version", SubsetRef::Expression(s("{[Version].[v]}"))),
                selected: None,
            }],
            suppress_empty_columns: true,
            suppress_empty_rows: false,
            format_string: s("0.00"),
            extract: Default::default(),
        }),
    };
    let mdx_view = View { name: s("Mdx view"), kind: ViewKind::mdx("SELECT {} ON 0 FROM [C]") };
    let mdx_view_with_settings = View {
        name: s("Mdx view for a process"),
        kind: ViewKind::Mdx {
            mdx: s("SELECT {} ON 0 FROM [C]"),
            extract: crate::view::ViewExtract { skip_rule_values: true, ..crate::view::ViewExtract::NONE },
        },
    };
    let mut process = crate::ti::Process::new("Load");
    process.prolog = s("x = 1;\r\n");
    let mut chore = crate::ti::Chore::new("Nightly", -5);
    chore.tasks.push(crate::ti::ChoreTask { process: s("Load"), parameters: Vec::new() });
    let annotation = crate::annotation::Annotation {
        id: s("n1"),
        cube: s("C"),
        coords: vec![1, 2],
        text: s("checked"),
        creator: s("ana"),
        created_ms: 1,
        updated_by: Some(s("bo")),
        updated_ms: Some(2),
        extra: vec![(s("colour"), s("\"teal\""))],
    };
    let token = crate::security::ApiToken {
        id: s("t1"),
        name: s("ci"),
        hash: s("h"),
        created_ms: 3,
        expires_ms: Some(u64::MAX),
    };
    let named = NamedCells {
        cube: s("C"),
        cells: vec![
            CellWrite { coords: vec![1, 2], value: CellValue::Number(2.0) },
            CellWrite { coords: vec![1, 3], value: CellValue::String(s("t")) },
        ],
        add: false,
        clear: false,
        closes: false,
        held: false,
        made_ms: None,
        meant: vec![
            vec![AddressedElement { id: 1, name: s("a"), element_type: ElementType::Numeric, hierarchy: None }],
            vec![
                AddressedElement { id: 2, name: s("b"), element_type: ElementType::Numeric, hierarchy: None },
                AddressedElement { id: 3, name: s("c"), element_type: ElementType::String, hierarchy: Some(s("H")) },
            ],
        ],
    };
    let membership = crate::config::ClusterMembership {
        cluster: 7,
        next: 2,
        nodes: vec![crate::config::MemberNode { id: 1, name: s("n1"), address: s("10.0.0.1:9000") }],
        shards: vec![vec![1]],
        lost: Vec::new(),
    };
    let write = Op::WriteCells { cube: s("C"), cells: cells.clone() };
    vec![
        Op::CreateDimension { name: s("Region") },
        Op::CreateDimension { name: String::new() },
        Op::CreateEmptyDimension { name: s("Empty") },
        Op::DeleteDimension { name: s("Region") },
        Op::CreateHierarchy { dimension: s("Region"), name: s("Alt") },
        Op::DeleteHierarchy { dimension: s("Region"), name: s("Alt") },
        Op::AddElement {
            dimension: s("Region"),
            hierarchy: s("Region"),
            name: s("Zoë 東"),
            element_type: ElementType::Numeric,
        },
        Op::AddElement { dimension: s("R"), hierarchy: s("R"), name: s("s"), element_type: ElementType::String },
        Op::DeleteElement { dimension: s("R"), hierarchy: s("R"), name: s("x") },
        Op::DetachElement { dimension: s("R"), hierarchy: s("R"), name: s("x") },
        Op::ReleaseElements { dimension: s("R") },
        Op::SetHierarchyProperties {
            dimension: s("R"),
            hierarchy: s("R"),
            level_names: vec![s("Top"), s("Leaf")],
            default_member: s("Total"),
        },
        Op::SortDimension {
            dimension: s("R"),
            elements: s("ByName"),
            elements_descending: true,
            components: s("ByName"),
            components_descending: false,
        },
        Op::ReorderElements { dimension: s("R"), hierarchy: s("R"), names: vec![s("b"), s("a")] },
        Op::PlaceElements { dimension: s("R"), hierarchy: s("R"), places: vec![(s("a"), s("b"))] },
        Op::AddEdge { dimension: s("R"), hierarchy: s("R"), parent: s("T"), child: s("a"), weight: -0.5 },
        Op::DeleteEdge { dimension: s("R"), hierarchy: s("R"), parent: s("T"), child: s("a") },
        Op::UpdateEdge { dimension: s("R"), hierarchy: s("R"), parent: s("T"), child: s("a"), weight: 1e300 },
        Op::AddAttribute { dimension: s("R"), name: s("Caption"), kind: AttributeKind::Alias },
        Op::PlaceAttribute { dimension: s("R"), name: s("Caption"), after: String::new() },
        Op::ReplaceHierarchy {
            dimension: s("R"),
            hierarchy: s("R"),
            elements: Some(vec![(s("T"), ElementType::Consolidated), (s("a"), ElementType::Numeric)]),
            edges: Some(vec![(s("T"), s("a"), 1.0)]),
        },
        Op::ReplaceHierarchy { dimension: s("R"), hierarchy: s("R"), elements: None, edges: None },
        Op::CreateSubset {
            dimension: s("R"),
            hierarchy: s("R"),
            name: s("Dyn"),
            expression: Some(s("{[R].Members}")),
            elements: Vec::new(),
        },
        Op::CreateSubset {
            dimension: s("R"),
            hierarchy: s("R"),
            name: s("St"),
            expression: None,
            elements: vec![s("a")],
        },
        Op::DeleteSubset { dimension: s("R"), hierarchy: s("R"), name: s("St") },
        Op::AddSubsetElements {
            dimension: s("R"),
            hierarchy: s("R"),
            name: s("St"),
            elements: vec![s("b")],
            at: Some(usize::MAX),
        },
        Op::RemoveSubsetElements { dimension: s("R"), hierarchy: s("R"), name: s("St"), elements: None, at: None },
        Op::RemoveSubsetElements {
            dimension: s("R"),
            hierarchy: s("R"),
            name: s("St"),
            elements: Some(vec![s("b")]),
            at: Some(0),
        },
        Op::SetSubsetAll { dimension: s("R"), hierarchy: s("R"), name: s("St") },
        Op::DeleteAttribute { dimension: s("R"), name: s("Caption") },
        Op::AddObjectAttribute { cubes: true, name: s("Owner"), kind: AttributeKind::String },
        Op::DeleteObjectAttribute { cubes: false, name: s("Owner") },
        Op::SetAttribute {
            dimension: s("R"),
            hierarchy: s("R"),
            element: s("a"),
            attribute: s("Size"),
            value: Some(AttrValue::Number(3.25)),
        },
        Op::SetAttribute {
            dimension: s("R"),
            hierarchy: s("R"),
            element: s("a"),
            attribute: s("Caption"),
            value: Some(AttrValue::Text(s("A"))),
        },
        Op::SetAttribute {
            dimension: s("R"),
            hierarchy: s("R"),
            element: s("a"),
            attribute: s("Caption"),
            value: None,
        },
        Op::CreateCube { name: s("C"), dimensions: vec![s("R"), s("Month"), s("Version")] },
        Op::DeleteCube { name: s("C") },
        Op::SetRules { cube: s("C"), rules: Some(s("['a'] = N: 1;")) },
        Op::SetRules { cube: s("C"), rules: None },
        Op::CreateUser { name: s("ana"), friendly_name: Some(s("Ana")), password_hash: Some(s("h")), enabled: true },
        Op::UpdateUser {
            name: s("ana"),
            friendly_name: None,
            password_hash: None,
            enabled: Some(false),
            earlier_kept: 4,
        },
        Op::UserSignedIn { name: s("ana") },
        Op::DeleteUser { name: s("ana") },
        Op::SetUserGroups { user: s("ana"), groups: vec![s("ADMIN"), s("Planners")] },
        Op::CreateGroup { name: s("Planners") },
        Op::SetAnnotation { annotation },
        Op::DeleteAnnotation { id: s("n1") },
        Op::CreateSandbox { owner: s("ana"), name: s("What if") },
        Op::DeleteSandbox { owner: s("ana"), name: s("What if") },
        Op::SandboxWrite { owner: s("ana"), name: s("What if"), cube: s("C"), cells: cells.clone() },
        Op::DiscardSandbox { owner: s("ana"), name: s("What if"), at_revision: Some(7) },
        Op::DiscardSandbox { owner: s("ana"), name: s("What if"), at_revision: None },
        Op::ShareSandbox { owner: s("ana"), name: s("What if"), users: vec![s("bo")] },
        Op::CopySandbox { owner: s("ana"), name: s("What if"), to_owner: s("bo"), to_name: s("Copy") },
        Op::CreatePrivateView { user: s("ana"), cube: s("C"), view: native.clone() },
        Op::DeletePrivateView { user: s("ana"), cube: s("C"), name: s("Native view") },
        Op::PatchPrivateView { user: s("ana"), cube: s("C"), name: s("Native view"), patch: ViewPatch::default() },
        Op::CreatePrivateSubset {
            user: s("ana"),
            dimension: s("R"),
            hierarchy: s("R"),
            name: s("Mine"),
            expression: None,
            elements: vec![s("a")],
        },
        Op::DeletePrivateSubset { user: s("ana"), dimension: s("R"), hierarchy: s("R"), name: s("Mine") },
        Op::AddPrivateSubsetElements {
            user: s("ana"),
            dimension: s("R"),
            hierarchy: s("R"),
            name: s("Mine"),
            elements: vec![s("b")],
        },
        Op::RemovePrivateSubsetElements {
            user: s("ana"),
            dimension: s("R"),
            hierarchy: s("R"),
            name: s("Mine"),
            elements: Some(vec![s("b")]),
        },
        Op::SetHolds {
            user: s("ana"),
            cube: s("C"),
            change: crate::spread::HoldChange {
                action: crate::spread::HoldAction::HoldConsolidated,
                cells: vec![vec![1, 2, 3]],
            },
        },
        Op::DeleteGroup { name: s("Planners") },
        Op::CreateView { cube: s("C"), view: mdx_view },
        Op::CreateView { cube: s("C"), view: mdx_view_with_settings },
        Op::CreateView { cube: s("C"), view: native },
        Op::DeleteView { cube: s("C"), name: s("Mdx view") },
        Op::PatchView { cube: s("C"), name: s("Native view"), patch: ViewPatch::default() },
        Op::SetProcess { process },
        Op::DeleteProcess { name: s("Load") },
        Op::PatchProcess { name: s("Load"), patch: Default::default() },
        Op::SetChore { chore },
        Op::PatchChore { name: s("Nightly"), patch: Default::default() },
        Op::DeleteChore { name: s("Nightly") },
        Op::AssignShard { cube: s("C"), shard: u32::MAX },
        Op::SetClusterMembership { membership },
        Op::MoveCube { cube: s("C"), staged: s("C moving"), pages: u64::MAX, made_ms: None },
        Op::SetLock { target: LockTarget::Cube(s("C")), owner: Some(s("ana")) },
        Op::SetLock { target: LockTarget::Element { dimension: s("R"), element: s("a") }, owner: None },
        write.clone(),
        Op::WriteCells { cube: s("C"), cells: Vec::new() },
        Op::IncrementCells { cube: s("C"), cells: cells.clone() },
        Op::SpilledCells { file: s("cells-0000000000000001.spill"), cells: 1 << 40 },
        Op::ReserveData { cube: s("C"), user: s("ana"), address: vec![s("a"), String::new()], force: true, time: 9 },
        Op::PrepareTx { txid: s("tx-1"), shard: 2, writes: vec![named] },
        Op::CommitTx { txid: s("tx-1"), shard: 2 },
        Op::AbortTx { txid: s("tx-2"), shard: 0 },
        Op::DecideTx { txid: s("tx-1"), commit: true, shards: vec![1, 2], uncommitted: false },
        Op::AckTx { acks: vec![(s("tx-1"), 2)] },
        Op::ReleaseData { cube: s("C"), user: String::new(), address: Vec::new(), all: true },
        Op::ClearCube { cube: s("C") },
        Op::CreateApiToken { user: s("ana"), token },
        Op::DeleteApiToken { user: s("ana"), id: s("t1") },
        Op::OldValues { cube: s("C"), cells },
        Op::Addressed { meant: meant.clone(), op: Box::new(write) },
        Op::Addressed {
            meant: meant.clone(),
            op: Box::new(Op::Addressed {
                meant,
                op: Box::new(Op::SetAttribute {
                    dimension: s("R"),
                    hierarchy: s("R"),
                    element: s("a"),
                    attribute: s("Size"),
                    value: None,
                }),
            }),
        },
    ]
}

fn cbor(value: &impl Serialize) -> Vec<u8> {
    let mut out = Vec::new();
    ciborium::into_writer(value, &mut out).unwrap();
    out
}

/// Every kind of operation is logged and read back as it was written, to
/// the byte: one a record, all in one record encoded ahead (a large one,
/// its checksum worked out ahead), and all in one record written as a
/// replicated one. Each is tagged by its kind's name (the logs name the
/// kind, not its place). The one kind never logged is refused, and its
/// record's place is given to the next.
#[test]
fn every_kind_of_operation_is_logged_and_read_back_as_written() {
    let ops = samples();
    let seen: std::collections::BTreeSet<&str> = ops.iter().map(kind).collect();
    let missing: Vec<&&str> = KINDS.iter().filter(|k| **k != "PublishSandbox" && !seen.contains(**k)).collect();
    assert!(missing.is_empty(), "kinds with no sample: {missing:?}");
    for op in &ops {
        let value: ciborium::Value = ciborium::from_reader(&cbor(op)[..]).unwrap();
        let ciborium::Value::Map(tagged) = value else { panic!("{op:?} is not tagged") };
        assert_eq!(tagged.len(), 1);
        assert_eq!(tagged[0].0.as_text(), Some(kind(op)));
    }
    // (The places `TxOps` writes its cell writes at.)
    let place = |k: &str| KINDS.iter().position(|x| *x == k).unwrap();
    assert_eq!((place("WriteCells"), place("IncrementCells"), place("OldValues")), (68, 69, 81));

    let dir = tempfile::tempdir().unwrap();
    let wal = Wal::open(dir.path(), 1, SyncMode::Never, 1 << 20).unwrap();
    for op in &ops {
        wal.append_deferred(std::slice::from_ref(op)).unwrap();
    }
    let mut all = ops.clone();
    while cbor(&all).len() < CRC_AHEAD {
        all.extend(ops.iter().cloned());
    }
    let encoded = Wal::encode_ops(&all).unwrap();
    assert!(encoded.1.is_some());
    let n = ops.len() as u64;
    assert_eq!(wal.append_encoded(&encoded, 3).unwrap(), n + 1);
    let replicated = LogRecord {
        lsn: n + 2,
        timestamp_us: 11,
        ops: all.clone(),
        catalog_lsn: 3,
        user: Some("bo".into()),
        users: Vec::new(),
        depends: Some(1),
    };
    wal.append_record(&replicated).unwrap();
    let publish = Op::PublishSandbox { owner: "ana".into(), name: "What if".into(), at_revision: None };
    assert!(Wal::encode_ops(&[publish.clone()][..]).is_err());
    assert!(wal.append_deferred(&[publish]).is_err());
    assert_eq!(wal.append(&[op("after")]).unwrap(), n + 3, "the refused one took no place");
    drop(wal);

    let records = read(dir.path(), 0).unwrap();
    assert_eq!(records.len() as u64, n + 3);
    for (i, op) in ops.iter().enumerate() {
        assert_eq!(records[i].ops, std::slice::from_ref(op));
        assert_eq!(cbor(&records[i].ops), cbor(&[op]), "{}", kind(op));
    }
    assert_eq!(records[n as usize].ops, all);
    assert_eq!(cbor(&records[n as usize + 1].ops), cbor(&all));
    assert_eq!(payload_of(&records[n as usize + 1]), payload_of(&replicated));
    // Every record is the bytes its reader's own type is written as.
    assert_eq!(payloads_in(dir.path()), bytes_of(&records));
}

/// The operations of a transaction's overlays are written as the
/// operations they are read back as, byte for byte: cleared cubes first,
/// then each overlay's writes, increments and the other operations.
#[test]
fn a_transactions_cells_are_logged_as_the_operations_they_read_back_as() {
    use crate::store::Overlay;
    let mut writes = Overlay::default();
    writes.put(&[1, 2], &CellValue::Number(4.5));
    writes.put(&[1, 3], &CellValue::Number(-0.0));
    writes.put(&[2, 2], &CellValue::String("note".into()));
    let mut adds = Overlay::default();
    adds.add_number(&[1 << 28, u32::MAX], 2.0);
    let empty = Overlay::default();
    let clears = [Op::ClearCube { cube: "C".into() }];
    let others = [op("d"), Op::DeleteCube { name: "D".into() }];
    for (overlays, increments, ops) in [
        (vec![("C", &writes)], vec![("C", &adds)], &others[..]),
        (vec![("C", &empty)], vec![], &others[..0]),
        (vec![], vec![("Zoë", &adds)], &others[..1]),
    ] {
        let tx = crate::ops::TxOps { clears: &clears, overlays: &overlays, adds: &increments, ops, old: &[] };
        let bytes = cbor(&tx);
        let back: Vec<Op> = ciborium::from_reader(&bytes[..]).unwrap();
        assert_eq!(back.len(), 1 + overlays.len() + increments.len() + ops.len());
        assert_eq!(cbor(&back), bytes);
        let encoded = Wal::encode_ops(&tx).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let wal = Wal::open(dir.path(), 1, SyncMode::Never, 1 << 20).unwrap();
        wal.append_encoded(&encoded, 0).unwrap();
        drop(wal);
        assert_eq!(cbor(&read(dir.path(), 0).unwrap()[0].ops), bytes);
    }
}

// ----- a record's fields -----

/// A record's numbers at every size their encoding takes (its position,
/// time, catalog position and dependency), its user's name at every
/// length a text's encoding takes (in bytes, of letters of one byte and
/// of several), operations just under, at and over the size whose
/// checksum is worked out ahead: each read back as written, and each
/// frame the bytes the reader's own type is written as (the log's own
/// encoder and serde's agree).
#[test]
fn a_records_fields_at_every_size_their_encoding_takes_read_back() {
    // Positions: a log starting at each size (the second record one past).
    for first in UINT_SIZES.iter().copied().filter(|v| *v > 0).chain([u64::MAX - 2]) {
        let dir = tempfile::tempdir().unwrap();
        let wal = Wal::open(dir.path(), first, SyncMode::Never, 1 << 20).unwrap();
        assert_eq!(wal.append(&[op("a")]).unwrap(), first);
        let taken = wal.take_encoded(&Wal::encode_ops(&[op("b")][..]).unwrap(), first, first - 1).unwrap();
        assert_eq!(wal.write_taken(taken).unwrap(), first + 1);
        drop(wal);
        let records = read(dir.path(), first - 1).unwrap();
        assert_eq!(
            records.iter().map(|r| (r.lsn, r.depends)).collect::<Vec<_>>(),
            [(first, None), (first + 1, Some(first - 1))]
        );
        assert_eq!(payloads_in(dir.path()), bytes_of(&records));
    }

    let dir = tempfile::tempdir().unwrap();
    let wal = Wal::open(dir.path(), 1, SyncMode::Never, 1 << 24).unwrap();
    let mut expect: Vec<(u64, Option<String>, Option<u64>)> = Vec::new();
    // Catalog positions and dependencies: every pair, a dependency at the
    // catalog position being none.
    for &catalog in UINT_SIZES.iter().chain(&[u64::MAX]) {
        for &depends in UINT_SIZES.iter().chain(&[u64::MAX]).filter(|d| **d <= catalog) {
            let taken = wal.take_encoded(&Wal::encode_ops(&[op("c")][..]).unwrap(), catalog, depends).unwrap();
            wal.write_taken(taken).unwrap();
            expect.push((catalog, None, (depends < catalog).then_some(depends)));
        }
    }
    // Users: names of every length their encoding takes.
    let mut names: Vec<String> = [0usize, 1, 23, 24, 255, 256, 65_535, 65_536].iter().map(|n| "u".repeat(*n)).collect();
    // (Of letters of two, three and four bytes: lengths in bytes across
    // the same sizes, fewer letters.)
    for (letter, n) in [("é", 12usize), ("é", 128), ("東", 8), ("東", 85), ("𝄞", 6), ("𝄞", 16_384)] {
        names.push(letter.repeat(n));
    }
    names.push("Zoë Ångström-東京 🙂".into());
    for name in &names {
        crate::audit::act_as(name, || wal.append_deferred(&[op("u")])).unwrap();
        crate::audit::act_as(name, || wal.append_encoded_aside(&Wal::encode_ops(&[op("v")][..]).unwrap())).unwrap();
        expect.push((0, Some(name.clone()), None));
        expect.push((0, Some(name.clone()), None));
    }
    // Operations around the size whose checksum is worked out ahead.
    let overhead = Wal::encode_ops(&[op(&"x".repeat(1000))][..]).unwrap().0.len() - 1000;
    for size in [CRC_AHEAD - 1, CRC_AHEAD, CRC_AHEAD + 1] {
        let encoded = Wal::encode_ops(&[op(&"x".repeat(size - overhead))][..]).unwrap();
        assert_eq!(encoded.0.len(), size);
        assert_eq!(encoded.1.is_some(), size >= CRC_AHEAD);
        crate::audit::act_as("rowan", || wal.append_encoded(&encoded, 24)).unwrap();
        expect.push((24, Some("rowan".into()), None));
    }
    let last = wal.last_lsn();
    // Times: a replicated record keeps the one it was given.
    for (i, &time) in UINT_SIZES.iter().chain(&[u64::MAX]).enumerate() {
        let r = LogRecord {
            lsn: last + 1 + i as u64,
            timestamp_us: time,
            ops: vec![op("t")],
            catalog_lsn: time,
            user: None,
            users: Vec::new(),
            depends: time.checked_sub(1),
        };
        wal.append_record(&r).unwrap();
        expect.push((time, None, time.checked_sub(1)));
    }
    drop(wal);
    let records = read(dir.path(), 0).unwrap();
    assert_eq!(records.len(), expect.len());
    let got: Vec<(u64, Option<String>, Option<u64>)> =
        records.iter().map(|r| (r.catalog_lsn, r.user.clone(), r.depends)).collect();
    assert_eq!(got, expect);
    for (i, r) in records.iter().enumerate() {
        assert_eq!(r.lsn, i as u64 + 1);
    }
    let times: Vec<u64> = records[last as usize..].iter().map(|r| r.timestamp_us).collect();
    assert_eq!(times, UINT_SIZES.iter().chain(&[u64::MAX]).copied().collect::<Vec<_>>());
    assert_eq!(payloads_in(dir.path()), bytes_of(&records));
}

// ----- sequences -----

/// What a shape of record written through the log holds: its catalog
/// position, user, users, dependency, operations.
type Expected = (u64, Option<String>, Vec<(u32, Option<String>)>, Option<u64>, Vec<Op>);

/// Writes a record of the given shape, by each way the log is written;
/// gives what it is to hold.
fn write_shape(wal: &Wal, shape: usize, i: usize) -> Expected {
    let ops = vec![op(&format!("r{i}"))];
    match shape {
        0 => {
            wal.append_deferred(&ops).unwrap();
            (0, None, Vec::new(), None, ops)
        }
        1 => {
            crate::audit::act_as("Zoë 東", || wal.append_encoded(&Wal::encode_ops(&ops).unwrap(), 300)).unwrap();
            (300, Some("Zoë 東".into()), Vec::new(), None, ops)
        }
        2 => {
            let taken = wal.take_encoded(&Wal::encode_ops(&ops).unwrap(), 70_000, 5).unwrap();
            wal.write_taken(taken).unwrap();
            (70_000, None, Vec::new(), Some(5), ops)
        }
        3 => {
            let ops = vec![op("a"), op("b")];
            let users = vec![(1, Some("ana".to_string())), (1, None)];
            let r = LogRecord {
                lsn: wal.last_lsn() + 1,
                timestamp_us: 77,
                ops: ops.clone(),
                catalog_lsn: 0,
                user: None,
                users: users.clone(),
                depends: None,
            };
            wal.append_record(&r).unwrap();
            (0, None, users, None, ops)
        }
        4 => {
            let ops: Vec<Op> = (0..700).map(|k| op(&format!("large-{i}-{k:04}"))).collect();
            let encoded = Wal::encode_ops(&ops).unwrap();
            assert!(encoded.1.is_some());
            wal.append_encoded(&encoded, 2).unwrap();
            (2, None, Vec::new(), None, ops)
        }
        _ => {
            wal.append_encoded_aside(&Wal::encode_ops(&ops).unwrap()).unwrap();
            (0, None, Vec::new(), None, ops)
        }
    }
}

/// Every sequence of up to three records of six shapes (written whole,
/// by a user of letters of several bytes, depending on an earlier
/// catalog record, several users' as a replicated record, large with its
/// checksum worked out ahead, written aside), in one segment and a
/// segment a record: read back as written, every segment named after its
/// first record.
#[test]
fn every_sequence_of_a_few_record_shapes_reads_back_as_written() {
    for len in 0..=3 {
        for seq in sequences(6, len) {
            // (Of three in one segment, those that end in a large record:
            // the others are in the sequences of two.)
            let sizes: &[u64] = if len < 3 || seq[2] == 4 { &[1 << 20, 1] } else { &[1] };
            for &segment_bytes in sizes {
                let dir = tempfile::tempdir().unwrap();
                let wal = Wal::open(dir.path(), 1, SyncMode::Never, segment_bytes).unwrap();
                let expect: Vec<Expected> = seq.iter().enumerate().map(|(i, s)| write_shape(&wal, *s, i)).collect();
                drop(wal);
                let records = read(dir.path(), 0).unwrap();
                let got: Vec<Expected> = records
                    .iter()
                    .map(|r| (r.catalog_lsn, r.user.clone(), r.users.clone(), r.depends, r.ops.clone()))
                    .collect();
                assert_eq!(got, expect, "{seq:?}");
                for (i, r) in records.iter().enumerate() {
                    assert_eq!(r.lsn, i as u64 + 1, "{seq:?}");
                }
                assert_eq!(payloads_in(dir.path()), bytes_of(&records));
                check_segment_names(dir.path());
                let segments = list_segments(dir.path()).unwrap().len();
                assert_eq!(segments, if segment_bytes == 1 { len.max(1) } else { 1 }, "{seq:?}");
            }
        }
    }
    // No log at all, and a folder that is not there.
    let dir = tempfile::tempdir().unwrap();
    assert!(read(dir.path(), 0).unwrap().is_empty());
    assert!(read(&dir.path().join("none"), 5).unwrap().is_empty());
    assert_eq!(replay(dir.path(), 5, |_| Ok(())).unwrap(), 5);
}

// ----- a log cut short -----

/// Reads a log whose last segment is `bytes` cut at `cut` (after the
/// whole segments `before`), and checks it against the records whole in
/// it: read as those, the file cut back to them (left as it is when its
/// header is not whole), nothing kept aside (a cut is no damage), and
/// read the same again.
fn check_cut(dir: &Path, before: &[LogRecord], records: &[LogRecord], cut: usize, what: &str) {
    clear(dir);
    let first_last = before.len() as u64 + 1;
    if !before.is_empty() {
        put_segment(dir, 1, &segment_of(before).0);
    }
    let (bytes, ends) = segment_of(records);
    let path = put_segment(dir, first_last, &bytes[..cut]);
    let whole = ends.iter().filter(|e| **e <= cut).count();
    let expect: Vec<LogRecord> = before.iter().chain(&records[..whole]).cloned().collect();
    let got = read(dir, 0).unwrap_or_else(|e| panic!("{what} cut at {cut}: {e}"));
    assert_eq!(bytes_of(&got), bytes_of(&expect), "{what} cut at {cut}");
    let kept =
        if cut < HEADER_LEN as usize { cut } else { whole.checked_sub(1).map_or(HEADER_LEN as usize, |w| ends[w]) };
    assert_eq!(fs::metadata(&path).unwrap().len() as usize, kept, "{what} cut at {cut}");
    assert!(!damaged_beside(&path).exists(), "{what} cut at {cut}");
    assert_eq!(bytes_of(&read(dir, 0).unwrap()), bytes_of(&expect), "{what} cut at {cut}, again");
}

/// Logs of records of every sequence of shapes, cut: at every byte for
/// sequences of up to `every` records, at the bytes around each frame's
/// edges and others picked by a fixed seed for those of up to three.
fn check_cuts(every: usize) {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    for len in 1..=every {
        for seq in sequences(SMALL_SHAPES, len) {
            let records: Vec<LogRecord> = seq.iter().enumerate().map(|(i, s)| shaped(i as u64 + 1, *s)).collect();
            let full = segment_of(&records).0.len();
            for cut in 0..=full {
                check_cut(dir, &[], &records, cut, &format!("{seq:?}"));
            }
        }
    }
    let mut seed = 0x05EE_DCA7_u64;
    for seq in (every + 1..=3).flat_map(|len| sequences(SMALL_SHAPES, len)) {
        let records: Vec<LogRecord> = seq.iter().enumerate().map(|(i, s)| shaped(i as u64 + 1, *s)).collect();
        let (bytes, ends) = segment_of(&records);
        let mut cuts: Vec<usize> = vec![bytes.len()];
        if seq.len() < 3 {
            cuts.extend([0, 11, 12, 13]);
        }
        // (Of three records, around the last frame's edges: those of the
        // others are among the sequences of two.)
        let edges = if seq.len() < 3 { &ends[..] } else { &ends[ends.len() - 2..] };
        for &end in edges {
            cuts.extend([end - 1, end, end + 1, end + 4, end + 8, end + 9]);
        }
        for _ in 0..2 {
            seed = crate::xorshift(seed);
            cuts.push(seed as usize % bytes.len());
        }
        cuts.retain(|c| *c <= bytes.len());
        for cut in cuts {
            check_cut(dir, &[], &records, cut, &format!("{seq:?}"));
        }
    }
}

/// A log cut at any byte (a write a crash cut short) is read as the
/// records whole before the cut and no more, and cut back to them: every
/// sequence of one record of four shapes at every byte, and of two and
/// three at the bytes around each frame's edges and at others picked by
/// a fixed seed (every byte of them: the test ignored below); a last
/// segment after a whole one at every byte too. An earlier segment cut
/// anywhere is refused.
#[test]
fn a_log_cut_at_any_byte_reads_as_its_whole_records_and_is_cut_back_to_them() {
    check_cuts(1);
    let dir = tempfile::tempdir().unwrap();
    // After a whole segment: the last one cut anywhere.
    let before = [shaped(1, 0), shaped(2, 3)];
    let records = [shaped(3, 1), shaped(4, 2)];
    for cut in 0..=segment_of(&records).0.len() {
        check_cut(dir.path(), &before, &records, cut, "the last of two segments");
    }
    // An earlier segment cut anywhere: refused, both left as they are.
    let (first, _) = segment_of(&before);
    let (second, _) = segment_of(&records);
    for cut in 0..first.len() {
        clear(dir.path());
        let a = put_segment(dir.path(), 1, &first[..cut]);
        let b = put_segment(dir.path(), 3, &second);
        // (Cut to its header, the log reads as one starting at 3, which
        // only a checkpoint before it explains.)
        assert!(read(dir.path(), 0).is_err(), "the first of two segments cut at {cut}");
        assert_eq!(fs::metadata(&a).unwrap().len() as usize, cut);
        assert_eq!(fs::read(&b).unwrap(), second);
    }
}

/// Every sequence of up to three records of four shapes cut at every
/// byte (about 20,000 cuts: 4 minutes in a debug build).
#[test]
#[ignore = "every byte of every sequence of three: minutes in a debug build"]
fn a_log_of_every_sequence_cut_at_every_byte_reads_as_its_whole_records() {
    check_cuts(3);
}

// ----- a log changed -----

/// Reads the log `segments` (first LSN, bytes) after changing the byte at
/// `at` of segment `which` by `mask`; checks what the reader does
/// against what the change is: in an earlier segment, or in a header,
/// refused; in a record before the last of the last segment, refused as
/// damage in the middle and left as it is; in the last record, the
/// records before it read and the rest cut away (kept aside when the
/// frame was all there).
fn check_changed(dir: &Path, segments: &[(u64, Vec<LogRecord>)], which: usize, at: usize, mask: u8) {
    clear(dir);
    let mut paths = Vec::new();
    let mut all = Vec::new();
    let mut changed_ends = Vec::new();
    let mut changed_len = 0;
    for (i, (first, records)) in segments.iter().enumerate() {
        let (mut bytes, ends) = segment_of(records);
        if i == which {
            bytes[at] ^= mask;
            changed_ends = ends;
            changed_len = bytes.len();
        }
        paths.push(put_segment(dir, *first, &bytes));
        all.extend(records.iter().cloned());
    }
    let what = format!("segment {which}, byte {at} ^ {mask:#04x}");
    let result = read(dir, 0);
    let last = which + 1 == segments.len();
    let frame = changed_ends.iter().position(|e| at < *e);
    match frame {
        Some(k) if last && at >= HEADER_LEN as usize => {
            let start = if k == 0 { HEADER_LEN as usize } else { changed_ends[k - 1] };
            if k + 1 == changed_ends.len() {
                let before: usize = segments[..which].iter().map(|(_, r)| r.len()).sum();
                let got = result.unwrap_or_else(|e| panic!("{what}: {e}"));
                assert_eq!(bytes_of(&got), bytes_of(&all[..before + k]), "{what}");
                assert_eq!(fs::metadata(&paths[which]).unwrap().len() as usize, start, "{what}");
                let aside = damaged_beside(&paths[which]);
                // (A change past its length leaves the frame all there and
                // wrong: kept aside.)
                assert!(at < start + 4 || aside.exists(), "{what}: not kept aside");
                if aside.exists() {
                    assert_eq!(fs::metadata(&aside).unwrap().len() as usize, changed_len - start, "{what}");
                }
            } else {
                let e = result.err().unwrap_or_else(|| panic!("{what}: read")).to_string();
                assert!(e.contains("damaged in its middle"), "{what}: {e}");
                assert_eq!(fs::metadata(&paths[which]).unwrap().len() as usize, changed_len, "{what}");
            }
        }
        _ => {
            assert!(result.is_err(), "{what}: read");
            assert_eq!(fs::metadata(&paths[which]).unwrap().len() as usize, changed_len, "{what}");
        }
    }
}

/// Logs of one to three records of each shape, and a last segment after
/// a whole one, changed at every byte: the header and first frame header
/// of the first log at each of their bits, the rest by one mask (every
/// bit of every byte: `every_bit`).
fn check_changes(every_bit: bool) {
    let dir = tempfile::tempdir().unwrap();
    let logs: Vec<Vec<(u64, Vec<LogRecord>)>> = vec![
        vec![(1, vec![shaped(1, 0)])],
        vec![(1, vec![shaped(1, 3), shaped(2, 1)])],
        vec![(1, vec![shaped(1, 2), shaped(2, 0), shaped(3, 3)])],
        vec![(1, vec![shaped(1, 1), shaped(2, 0)]), (3, vec![shaped(3, 0), shaped(4, 2)])],
    ];
    for (n, log) in logs.iter().enumerate() {
        for which in 0..log.len() {
            let len = segment_of(&log[which].1).0.len();
            for at in 0..len {
                let masks: Vec<u8> = match every_bit || (n == 0 && at < 20) {
                    true => (0..8).map(|b| 1u8 << b).collect(),
                    false => vec![[0x55, 0xA2, 0xFF][at % 3]],
                };
                for mask in masks {
                    check_changed(dir.path(), log, which, at, mask);
                }
            }
        }
    }
}

/// A log changed at any byte (one bit, or several of one byte) is never
/// read as other records: a change in a header or an earlier segment is
/// refused; in a record before the last of the last segment it is damage
/// in the middle, refused with the file left as it is; in the last
/// record, that record is cut away and kept aside.
#[test]
fn a_log_changed_at_any_byte_is_refused_or_loses_only_its_last_record() {
    check_changes(false);
}

/// The same, at every bit of every byte of each log.
#[test]
#[ignore = "every bit of every log: a minute in a debug build"]
fn a_log_changed_at_any_bit_is_refused_or_loses_only_its_last_record() {
    check_changes(true);
}

// ----- zeros -----

/// Zeros at the end of a log (a file grown and not yet written: a frame
/// of zeros passes its checksum, the checksum of no bytes being zero)
/// are cut away and kept aside, after any number of records and of any
/// length; zeros in place of the last record too. Zeros before a whole
/// record are damage in the middle: refused, the file left as it is. In
/// an earlier segment they are refused. A log read while it is written
/// ends at them and leaves them.
#[test]
fn zeros_at_the_end_of_a_log_are_cut_away_and_zeros_before_records_are_refused() {
    let records = [shaped(1, 0), shaped(2, 3), shaped(3, 1)];
    for count in 0..=records.len() {
        let (bytes, ends) = segment_of(&records[..count]);
        for zeros in (1..=40).chain([4096]) {
            let dir = tempfile::tempdir().unwrap();
            let mut file = bytes.clone();
            file.resize(bytes.len() + zeros, 0);
            let path = put_segment(dir.path(), 1, &file);
            let live: Vec<u64> = {
                let mut reader = LogReader::open_live(dir.path(), 0, u64::MAX).unwrap();
                std::iter::from_fn(|| reader.next_record().unwrap()).map(|r| r.lsn).collect()
            };
            assert_eq!(live, (1..=count as u64).collect::<Vec<_>>(), "{count} records, {zeros} zeros, live");
            assert_eq!(fs::read(&path).unwrap(), file, "a live read leaves the file");
            let got = read(dir.path(), 0).unwrap_or_else(|e| panic!("{count} records, {zeros} zeros: {e}"));
            assert_eq!(bytes_of(&got), bytes_of(&records[..count]), "{count} records, {zeros} zeros");
            assert_eq!(fs::read(&path).unwrap(), bytes, "{count} records, {zeros} zeros: cut back");
            if zeros >= 8 {
                assert_eq!(fs::read(damaged_beside(&path)).unwrap(), vec![0; zeros]);
            }
            // In an earlier segment: refused.
            if count == 0 {
                continue;
            }
            let dir = tempfile::tempdir().unwrap();
            put_segment(dir.path(), 1, &file);
            put_segment(dir.path(), count as u64 + 1, &segment_of(&[shaped(count as u64 + 1, 0)]).0);
            assert!(read(dir.path(), 0).is_err(), "{count} records, {zeros} zeros, then a segment");
        }
        // The last record's bytes all zeros.
        if count > 0 {
            let dir = tempfile::tempdir().unwrap();
            let mut file = bytes.clone();
            let start = if count == 1 { HEADER_LEN as usize } else { ends[count - 2] };
            file[start..].fill(0);
            let path = put_segment(dir.path(), 1, &file);
            assert_eq!(bytes_of(&read(dir.path(), 0).unwrap()), bytes_of(&records[..count - 1]));
            assert_eq!(fs::metadata(&path).unwrap().len() as usize, start);
        }
    }
    // Zeros before a whole record.
    let (bytes, ends) = segment_of(&records);
    for zeros in [8, 9, 100] {
        let dir = tempfile::tempdir().unwrap();
        let mut file = bytes[..ends[0]].to_vec();
        file.extend(vec![0; zeros]);
        file.extend(&bytes[ends[0]..]);
        let path = put_segment(dir.path(), 1, &file);
        let e = read(dir.path(), 0).unwrap_err().to_string();
        assert!(e.contains("damaged in its middle"), "{zeros} zeros: {e}");
        assert_eq!(fs::read(&path).unwrap(), file);
    }
}

// ----- segment headers -----

/// A segment's header in every state: not whole (each length short of
/// it), a byte of its magic changed, another version. The last segment
/// with a header not whole, or one of another magic or version and
/// nothing after it, holds no records and is passed over (the only one,
/// of another version, is refused); one whole and
/// wrong with records after it is refused (they are not passed over as
/// if there were none). An earlier segment with a header not whole or
/// not this format's is refused. A segment of a header alone between
/// two others is read as holding nothing.
#[test]
fn a_segment_header_in_every_state_is_passed_over_or_refused() {
    let first = [shaped(1, 0), shaped(2, 1)];
    let second = [shaped(3, 2), shaped(4, 0)];
    let (first_bytes, _) = segment_of(&first);
    let (second_bytes, _) = segment_of(&second);
    let records = || bytes_of(&[first.to_vec(), second.to_vec()].concat());
    let mut headers: Vec<(Vec<u8>, &str)> =
        (0..HEADER_LEN as usize).map(|n| (header()[..n].to_vec(), "short")).collect();
    for i in 0..8 {
        let mut h = header();
        h[i] ^= 0x20;
        headers.push((h, "magic"));
    }
    for version in [0, VERSION - 1, VERSION + 1, u32::MAX] {
        let mut h = MAGIC.to_vec();
        h.extend(version.to_le_bytes());
        headers.push((h, "version"));
    }
    for (h, what) in &headers {
        let short = h.len() < HEADER_LEN as usize;
        // The last segment, a header alone.
        let dir = tempfile::tempdir().unwrap();
        put_segment(dir.path(), 1, &first_bytes);
        let path = put_segment(dir.path(), 3, h);
        let got = read(dir.path(), 0).unwrap_or_else(|e| panic!("{what} {h:?}, last, alone: {e}"));
        assert_eq!(bytes_of(&got), bytes_of(&first));
        assert_eq!(fs::read(&path).unwrap(), *h, "left as it is");
        // The only segment, a header alone.
        // (Of another version, it is refused: a folder of another version.)
        let dir = tempfile::tempdir().unwrap();
        put_segment(dir.path(), 1, h);
        match *what {
            "version" => assert!(read(dir.path(), 0).is_err(), "{what} {h:?}, only"),
            _ => assert!(read(dir.path(), 0).unwrap().is_empty(), "{what} {h:?}, only"),
        }
        if short {
            continue;
        }
        // The last segment, its records after it.
        let dir = tempfile::tempdir().unwrap();
        put_segment(dir.path(), 1, &first_bytes);
        let mut bytes = h.clone();
        bytes.extend(&second_bytes[HEADER_LEN as usize..]);
        let path = put_segment(dir.path(), 3, &bytes);
        assert!(read(dir.path(), 0).is_err(), "{what} {h:?}, last, with records");
        assert_eq!(fs::read(&path).unwrap(), bytes, "left as it is");
        // The only segment, its records after it.
        let dir = tempfile::tempdir().unwrap();
        put_segment(dir.path(), 1, &bytes);
        assert!(read(dir.path(), 0).is_err(), "{what} {h:?}, only, with records");
    }
    for (h, what) in &headers {
        // An earlier segment.
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = h.clone();
        if h.len() == HEADER_LEN as usize {
            bytes.extend(&first_bytes[HEADER_LEN as usize..]);
        }
        put_segment(dir.path(), 1, &bytes);
        put_segment(dir.path(), 3, &second_bytes);
        assert!(read(dir.path(), 0).is_err(), "{what} {h:?}, earlier");
    }
    // A header alone between two segments.
    let dir = tempfile::tempdir().unwrap();
    put_segment(dir.path(), 1, &first_bytes);
    put_segment(dir.path(), 2, &header());
    put_segment(dir.path(), 3, &second_bytes);
    assert_eq!(bytes_of(&read(dir.path(), 0).unwrap()), records());
    // A first segment of a header alone: the log starts at 3, which only
    // a checkpoint before it explains.
    let dir = tempfile::tempdir().unwrap();
    put_segment(dir.path(), 1, &header());
    put_segment(dir.path(), 3, &second_bytes);
    assert_eq!(read(dir.path(), 2).unwrap().len(), 2);
    let e = read(dir.path(), 0).unwrap_err().to_string();
    assert!(e.contains("starts at LSN 3 with no checkpoint"), "{e}");
}

// ----- checkpoints and segments -----

/// A log of ten records of several sizes over segments of one to three
/// records (rolled by size and by a checkpoint's rotation), read with each subset of its segments
/// still there, after each checkpoint position: the records after the
/// position, while they follow one another from it; a segment missing
/// in the middle is refused with the gap, a log from nothing refused
/// unless it starts at 1, and a log whose last segments are gone read up
/// to them (nothing tells their records were there).
#[test]
fn records_after_every_checkpoint_position_are_read_with_every_set_of_segments() {
    let dir = tempfile::tempdir().unwrap();
    let wal = Wal::open(dir.path(), 1, SyncMode::Never, 400).unwrap();
    for i in 0..10u64 {
        let size = [10, 150, 300, 20, 500, 40, 40, 40, 200, 5][i as usize];
        wal.append(&[op(&"x".repeat(size))]).unwrap();
        if i == 3 || i == 6 {
            wal.rotate().unwrap();
        }
    }
    drop(wal);
    check_segment_names(dir.path());
    let segments = list_segments(dir.path()).unwrap();
    assert!(segments.len() >= 6, "{} segments", segments.len());
    let all = read(dir.path(), 0).unwrap();
    assert_eq!(all.len(), 10);
    // The records each segment holds.
    let held: Vec<Vec<u64>> = segments
        .iter()
        .map(|(first, _)| {
            let sub = tempfile::tempdir().unwrap();
            let path = sub.path().join(segment_name(*first));
            fs::copy(&segments.iter().find(|(f, _)| f == first).unwrap().1, &path).unwrap();
            read(sub.path(), first - 1).unwrap().iter().map(|r| r.lsn).collect()
        })
        .collect();
    assert!(held.iter().all(|h| !h.is_empty() && h.len() <= 3), "{held:?}");
    for kept in 0u32..1 << segments.len() {
        let sub = tempfile::tempdir().unwrap();
        let mut there = Vec::new();
        for (i, (first, path)) in segments.iter().enumerate() {
            if kept & (1 << i) != 0 {
                fs::copy(path, sub.path().join(segment_name(*first))).unwrap();
                there.extend(held[i].iter().copied());
            }
        }
        for after in 0..=11u64 {
            // What the reader is to give.
            let later: Vec<u64> = there.iter().copied().filter(|l| *l > after).collect();
            let expect: std::result::Result<Vec<u64>, String> = match later.first() {
                None => Ok(Vec::new()),
                Some(&l) if after == 0 && l != 1 => Err(format!("starts at LSN {l}")),
                Some(&l) if after > 0 && l != after + 1 => Err(format!("expected {} got {l}", after + 1)),
                _ => match later.windows(2).find(|w| w[1] != w[0] + 1) {
                    Some(w) => Err(format!("expected {} got {}", w[0] + 1, w[1])),
                    None => Ok(later.clone()),
                },
            };
            let what = format!("segments {kept:#b}, after {after}");
            match (read(sub.path(), after), expect) {
                (Ok(got), Ok(expect)) => {
                    assert_eq!(got.iter().map(|r| r.lsn).collect::<Vec<_>>(), expect, "{what}");
                    let full = bytes_of(&all);
                    for r in &got {
                        assert_eq!(payload_of(r), full[r.lsn as usize - 1], "{what}");
                    }
                }
                (Err(e), Err(why)) => assert!(e.to_string().contains(&why), "{what}: {e} (not {why})"),
                (got, expect) => panic!("{what}: {:?} where {expect:?}", got.map(|g| g.len())),
            }
        }
    }
    // The last LSN read: the checkpoint's position where nothing follows.
    assert_eq!(replay(dir.path(), 10, |_| Ok(())).unwrap(), 10);
    assert_eq!(replay(dir.path(), 50, |_| Ok(())).unwrap(), 50);
    // A checkpoint's deletions: the segments wholly before its position.
    let wal = Wal::open(dir.path(), 11, SyncMode::Never, 400).unwrap();
    let next = wal.rotate().unwrap();
    assert_eq!(next, 11);
    wal.delete_segments_before(segments.iter().rev().find(|(f, _)| *f <= 8).unwrap().0).unwrap();
    drop(wal);
    assert_eq!(read(dir.path(), 7).unwrap().iter().map(|r| r.lsn).collect::<Vec<_>>(), [8, 9, 10]);
}

/// Records out of order in one segment (no writer writes them): one
/// past the next is a gap, refused; one at or before the last read is
/// passed over as one a checkpoint covers.
#[test]
fn records_out_of_order_in_a_segment_are_refused_at_a_gap() {
    for (lsns, expect) in [
        (vec![1, 2, 4], Err("LSN gap, expected 3 got 4")),
        (vec![1, 3], Err("LSN gap, expected 2 got 3")),
        (vec![2, 3], Ok(vec![2, 3])),
        (vec![1, 2, 2, 3], Ok(vec![1, 2, 3])),
        (vec![1, 2, 3, 1, 4], Ok(vec![1, 2, 3, 4])),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let records: Vec<LogRecord> = lsns.iter().map(|l| shaped(*l, 0)).collect();
        put_segment(dir.path(), lsns[0], &segment_of(&records).0);
        match (read(dir.path(), lsns[0] - 1), expect) {
            (Ok(got), Ok(expect)) => assert_eq!(got.iter().map(|r| r.lsn).collect::<Vec<_>>(), expect),
            (Err(e), Err(why)) => assert!(e.to_string().contains(why), "{lsns:?}: {e}"),
            (got, expect) => panic!("{lsns:?}: {:?} where {expect:?}", got.map(|g| g.len())),
        }
    }
}

// ----- writes that fail -----

/// A write that fails at any place among up to five (in one segment, and
/// in a segment a write, the segment just made when it fails) leaves the
/// log holding exactly the records acknowledged, under positions that
/// follow one another (the failed one's given again), each segment named
/// after its first record; the log reopened after them goes on from the
/// next.
#[test]
fn a_write_that_fails_at_any_place_leaves_exactly_the_records_acknowledged() {
    for n in 1..=5usize {
        for fail in 0..n {
            for segment_bytes in [1 << 20, 1] {
                let dir = tempfile::tempdir().unwrap();
                let wal = Wal::open(dir.path(), 1, SyncMode::Never, segment_bytes).unwrap();
                let mut acknowledged = Vec::new();
                for i in 0..n {
                    if i == fail {
                        wal.fail_next_write();
                    }
                    let name = format!("w{i}");
                    match wal.append(&[op(&name)]) {
                        Ok(lsn) => acknowledged.push((lsn, name)),
                        Err(e) => assert_eq!(i, fail, "{e}"),
                    }
                }
                assert_eq!(acknowledged.len(), n - 1);
                drop(wal);
                let what = format!("{n} writes, failing at {fail}, segments of {segment_bytes}");
                let got: Vec<(u64, String)> = read(dir.path(), 0)
                    .unwrap()
                    .iter()
                    .map(|r| match &r.ops[..] {
                        [Op::CreateDimension { name }] => (r.lsn, name.clone()),
                        other => panic!("{other:?}"),
                    })
                    .collect();
                assert_eq!(got, acknowledged, "{what}");
                for (i, (lsn, _)) in got.iter().enumerate() {
                    assert_eq!(*lsn, i as u64 + 1, "{what}");
                }
                check_segment_names(dir.path());
                let wal = Wal::open(dir.path(), n as u64, SyncMode::Never, segment_bytes).unwrap();
                assert_eq!(wal.append(&[op("again")]).unwrap(), n as u64);
                drop(wal);
                assert_eq!(read(dir.path(), 0).unwrap().len(), n, "{what}, reopened");
            }
        }
    }
}

// ----- the largest record -----

/// A record larger than the largest the log takes is refused before
/// anything of it is held, and its place given to the next. A frame
/// whose length is past the largest, at the end of the last segment, is
/// cut away as damage (kept aside); one of the largest length with fewer
/// bytes after it is a record cut short (not kept aside); either in an
/// earlier segment is refused.
#[test]
fn a_record_past_the_largest_is_refused_and_a_frame_claiming_one_is_cut_away() {
    let dir = tempfile::tempdir().unwrap();
    let wal = Wal::open(dir.path(), 1, SyncMode::Never, 1 << 20).unwrap();
    let mib = vec![0u8; 1 << 20];
    let mut parts: Vec<&[u8]> = vec![&mib[..]; (MAX_RECORD as usize) >> 20];
    parts.push(&[0]);
    let e = wal.take_payload(wal.inner.lock(), &parts, Some(0), false).err().unwrap().to_string();
    assert!(e.contains("too large"), "{e}");
    assert!(wal.inner.lock().pending.is_empty());
    assert_eq!(wal.append(&[op("a")]).unwrap(), 1);
    drop(wal);

    let records = [shaped(1, 0), shaped(2, 1)];
    let (bytes, _) = segment_of(&records);
    for (len, aside) in [(MAX_RECORD + 1, true), (u32::MAX, true), (MAX_RECORD, false), (1000, false)] {
        let mut file = bytes.clone();
        file.extend(len.to_le_bytes());
        file.extend([7u8; 40]);
        let dir = tempfile::tempdir().unwrap();
        let path = put_segment(dir.path(), 1, &file);
        assert_eq!(bytes_of(&read(dir.path(), 0).unwrap()), bytes_of(&records), "length {len}");
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(damaged_beside(&path).exists(), aside, "length {len}");
        let dir = tempfile::tempdir().unwrap();
        put_segment(dir.path(), 1, &file);
        put_segment(dir.path(), 3, &segment_of(&[shaped(3, 0)]).0);
        assert!(read(dir.path(), 0).is_err(), "length {len}, in an earlier segment");
    }
}

// ----- spilled cells -----

/// A file of spilled cells' frames is read back frame by frame as
/// written, an empty one as none; cut inside a frame or changed at any
/// byte it is refused. (Cut at a frame's end it reads as the frames
/// before: what tells that cells are missing is the count the record
/// gives, not the file.)
#[test]
fn a_file_of_spilled_frames_reads_back_or_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cells-0000000000000001.spill");
    let frames: Vec<Vec<Op>> = vec![
        vec![Op::WriteCells {
            cube: "C".into(),
            cells: vec![CellWrite { coords: vec![1, 2], value: CellValue::Number(3.0) }],
        }],
        vec![
            Op::IncrementCells {
                cube: "C".into(),
                cells: vec![CellWrite { coords: vec![1, 3], value: CellValue::Number(0.5) }],
            },
            Op::OldValues {
                cube: "C".into(),
                cells: vec![CellWrite { coords: vec![1, 3], value: CellValue::Number(1.0) }],
            },
        ],
        Vec::new(),
    ];
    let read_back = |path: &Path| -> Result<Vec<Vec<Op>>> {
        let mut out = Vec::new();
        read_frames(path, |ops| {
            out.push(ops);
            Ok(())
        })?;
        Ok(out)
    };
    for count in 0..=frames.len() {
        let mut writer = FrameWriter::create(&path).unwrap();
        for f in &frames[..count] {
            writer.push(f).unwrap();
        }
        writer.finish(true).unwrap();
        assert_eq!(read_back(&path).unwrap(), frames[..count]);
    }
    let bytes = fs::read(&path).unwrap();
    let mut ends = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        at += 8 + u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        ends.push(at);
    }
    for cut in 0..bytes.len() {
        fs::write(&path, &bytes[..cut]).unwrap();
        match ends.iter().position(|e| *e == cut) {
            Some(k) => assert_eq!(read_back(&path).unwrap(), frames[..=k], "cut at {cut}"),
            None if cut == 0 => assert!(read_back(&path).unwrap().is_empty()),
            None => assert!(read_back(&path).is_err(), "cut at {cut}"),
        }
    }
    for at in 0..bytes.len() {
        let mask = [0x01, 0x80, 0xFF][at % 3];
        let mut changed = bytes.clone();
        changed[at] ^= mask;
        fs::write(&path, &changed).unwrap();
        assert!(read_back(&path).is_err(), "byte {at} ^ {mask:#x}");
    }
    assert!(read_back(&dir.path().join("missing.spill")).is_err());
}

// ----- the cells' frame -----

/// Values at the edges of every form a frame holds them in (whole
/// numbers and multiples of each power of ten to 10^-10 at their
/// limits, numbers an f32 holds and those just past, negative zero,
/// infinities, NaN, the smallest and largest, texts empty and of
/// letters of several bytes): every pair and every triple, as cells of
/// one arity and of arities from none to three, at element ids of every
/// length their encoding takes, read back to the bit; every proper
/// prefix of a frame of one or two cells refused.
#[test]
fn every_pair_and_triple_of_edge_values_frames_and_reads_back_to_the_bit() {
    let mut values: Vec<CellValue> = Vec::new();
    for scale in 0..=10i32 {
        let p = 10f64.powi(scale);
        values.push(CellValue::Number((p + 1.0) / p));
    }
    for v in [
        0.0,
        -0.0,
        1e-11,
        8.9e15,
        9.1e15,
        -8.9e15,
        16_777_216.0,
        16_777_217.0,
        0.25,
        f64::from(f32::MAX),
        f64::MAX,
        f64::MIN_POSITIVE,
        5e-324,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        1.0 / 3.0,
    ] {
        values.push(CellValue::Number(v));
    }
    values.extend([CellValue::String(String::new()), CellValue::String("Zoë 東 🙂".into())]);
    let ids = [0u32, 127, 128, 16_383, 16_384, 1 << 21, (1 << 28) - 1, 1 << 28, u32::MAX];
    let same = |a: &[CellWrite], b: &[CellWrite]| {
        a.len() == b.len()
            && a.iter().zip(b).all(|(x, y)| {
                x.coords == y.coords
                    && match (&x.value, &y.value) {
                        (CellValue::Number(p), CellValue::Number(q)) => p.to_bits() == q.to_bits(),
                        (p, q) => p == q,
                    }
            })
    };
    let check = |cells: &[CellWrite], prefixes: bool| {
        let frame = cell_frame::encode(cells);
        let back = cell_frame::decode(&frame).unwrap();
        assert!(same(&back, cells), "{cells:?}");
        for cut in (0..frame.len()).filter(|_| prefixes) {
            assert!(cell_frame::decode(&frame[..cut]).is_err(), "{cells:?} cut at {cut}");
        }
    };
    let mut seed = 0xF4A3E5u64;
    let mut next = || {
        seed = crate::xorshift(seed);
        seed
    };
    check(&[], false);
    for v in &values {
        check(&[CellWrite { coords: vec![u32::MAX], value: v.clone() }], true);
    }
    for a in 0..values.len() {
        for b in 0..values.len() {
            let pair: Vec<CellWrite> = [a, b]
                .iter()
                .enumerate()
                .map(|(i, &v)| CellWrite { coords: vec![ids[(a + i) % ids.len()], 1], value: values[v].clone() })
                .collect();
            check(&pair, true);
            for c in 0..values.len() {
                let triple: Vec<CellWrite> = [a, b, c]
                    .iter()
                    .map(|&v| {
                        let arity = next() as usize % 4;
                        let coords = (0..arity).map(|_| ids[next() as usize % ids.len()]).collect();
                        CellWrite { coords, value: values[v].clone() }
                    })
                    .collect();
                check(&triple, false);
            }
        }
    }
    // The form each scale takes, at its limits.
    use cell_frame::Values;
    let kind = |vs: &[f64]| Values::of(|| vs.iter().map(|v| Some(*v)));
    for scale in 0..=10u8 {
        let p = 10f64.powi(i32::from(scale));
        let at = (p + 1.0) / p;
        assert_eq!(kind(&[at, 1.0]), Values::Scaled(scale), "{scale}");
    }
    assert_eq!(kind(&[1e-11, 0.3]), Values::Wide);
}

/// Damage at the end of the last segment followed by frames whose
/// checksum fits but which are no record (bytes that are not a record's,
/// a record cut short and framed, a frame of a file of spilled cells):
/// nothing whole follows the damage, so the tail is cut back to the
/// records before it and kept aside. A whole record after it instead is
/// damage in the middle, refused with the file as it was.
#[test]
fn frames_after_damage_that_are_no_records_are_cut_away_with_it() {
    let records = [shaped(1, 0), shaped(2, 3), shaped(3, 1)];
    let (bytes, ends) = segment_of(&records);
    let last = payload_of(&records[2]);
    let spilled = {
        let mut b = Vec::new();
        ciborium::into_writer(&vec![op("Spilled")], &mut b).unwrap();
        b
    };
    let not_records: [(&str, Vec<u8>); 4] = [
        ("bytes", b"not a record".to_vec()),
        ("a record cut short", last[..last.len() / 2].to_vec()),
        ("a list of operations", spilled),
        ("a number", vec![0x18, 0x2a]),
    ];
    for (what, payload) in &not_records {
        assert!(ciborium::from_reader::<LogRecord, _>(&payload[..]).is_err(), "{what} is no record");
        for damage in ["checksum", "length"] {
            let dir = tempfile::tempdir().unwrap();
            let mut file = bytes.clone();
            match damage {
                "checksum" => file[ends[1] + 4] ^= 0x01,
                _ => file[ends[1]..ends[1] + 4].copy_from_slice(&(MAX_RECORD + 1).to_le_bytes()),
            }
            file.extend(frame_of(payload));
            let path = put_segment(dir.path(), 1, &file);
            let got = read(dir.path(), 0).unwrap_or_else(|e| panic!("{what}, {damage}: {e}"));
            assert_eq!(bytes_of(&got), bytes_of(&records[..2]), "{what}, {damage}");
            assert_eq!(fs::read(&path).unwrap(), bytes[..ends[1]], "{what}, {damage}: cut back");
            assert_eq!(fs::read(damaged_beside(&path)).unwrap(), file[ends[1]..], "{what}, {damage}: kept aside");
            // A whole record after them: damage in the middle.
            let dir = tempfile::tempdir().unwrap();
            let mut middle = file.clone();
            middle.extend(frame_of(&payload_of(&shaped(4, 0))));
            let path = put_segment(dir.path(), 1, &middle);
            let e = read(dir.path(), 0).unwrap_err().to_string();
            assert!(e.contains("damaged in its middle"), "{what}, {damage}: {e}");
            assert_eq!(fs::read(&path).unwrap(), middle, "{what}, {damage}: left as it was");
        }
    }
}

/// A log read from nothing (no checkpoint before it) that starts at any
/// record but the first is refused, saying where it starts: its beginning
/// went with a checkpoint that is not there. One record missing is enough
/// (a log of records 2 to 4); from the first it reads whole. Read after a
/// checkpoint at the record before its first, the same log is read.
#[test]
fn a_log_read_from_nothing_that_does_not_start_at_its_first_record_is_refused() {
    for first in 1..=6u64 {
        for count in 1..=3u64 {
            let records: Vec<LogRecord> = (first..first + count).map(|l| shaped(l, (l % 6) as usize)).collect();
            let dir = tempfile::tempdir().unwrap();
            put_segment(dir.path(), first, &segment_of(&records).0);
            let what = format!("records {first} to {}", first + count - 1);
            match read(dir.path(), 0) {
                Ok(got) => {
                    assert_eq!(first, 1, "{what}: read from nothing");
                    assert_eq!(bytes_of(&got), bytes_of(&records), "{what}");
                }
                Err(e) => {
                    assert!(first > 1, "{what}: {e}");
                    assert!(
                        e.to_string().contains(&format!("starts at LSN {first} with no checkpoint")),
                        "{what}: {e}"
                    );
                }
            }
            let mut after = LogReader::open(dir.path(), first - 1).unwrap();
            let got: Vec<LogRecord> = std::iter::from_fn(|| after.next_record().unwrap()).collect();
            assert_eq!(bytes_of(&got), bytes_of(&records), "{what}, after {}", first - 1);
        }
    }
}

// ----- a shard's prepared writes -----

/// The writes a shard keeps of transactions over shards (their cells one
/// block of bytes at ids, with what each id meant), of seeded random
/// contents: logged and read back as written, to the byte; and a log of
/// a prepare, its commit and a second prepare cut at every byte and
/// changed at every byte reads as its whole records, as any log does.
#[test]
fn a_log_of_prepared_writes_reads_back_as_written_and_cut_or_changed_as_its_whole_records() {
    use crate::checkpoint::format_tests::{random_writes, Gen};
    let mut g = Gen(0x0007_c0de);
    let dir = tempfile::tempdir().unwrap();
    let wal = Wal::open(dir.path(), 1, SyncMode::Never, 1 << 16).unwrap();
    let mut ops = Vec::new();
    for round in 0..60u32 {
        let writes = (0..1 + g.below(3)).map(|_| random_writes(&mut g)).collect();
        let op = Op::PrepareTx { txid: format!("T-{round}"), shard: round % 3, writes };
        wal.append_deferred(std::slice::from_ref(&op)).unwrap();
        ops.push(op);
    }
    drop(wal);
    assert!(list_segments(dir.path()).unwrap().len() > 1, "over several segments");
    let records = read(dir.path(), 0).unwrap();
    assert_eq!(records.len(), ops.len());
    for (r, op) in records.iter().zip(&ops) {
        assert_eq!(r.ops, std::slice::from_ref(op));
        assert_eq!(cbor(&r.ops), cbor(&[op]));
    }
    assert_eq!(payloads_in(dir.path()), bytes_of(&records));
    // By hand: a prepare, its commit, a prepare of two lists of writes.
    let few = |g: &mut Gen| loop {
        let w = random_writes(g);
        if (1..5).contains(&w.cells.len()) {
            break w;
        }
    };
    let prepare = |txid: &str, writes: Vec<NamedCells>| Op::PrepareTx { txid: txid.into(), shard: 1, writes };
    let records = vec![
        LogRecord { ops: vec![prepare("T-a", vec![few(&mut g)])], catalog_lsn: 3, ..shaped(1, 0) },
        LogRecord { ops: vec![Op::CommitTx { txid: "T-a".into(), shard: 1 }], ..shaped(2, 1) },
        LogRecord { ops: vec![prepare("T-b", vec![few(&mut g), few(&mut g)])], ..shaped(3, 2) },
    ];
    let len = segment_of(&records).0.len();
    for cut in 0..=len {
        check_cut(dir.path(), &[], &records, cut, "prepared writes");
    }
    let log = vec![(1, records)];
    for at in 0..len {
        check_changed(dir.path(), &log, 0, at, [0x55, 0xA2, 0xFF][at % 3]);
    }
}
