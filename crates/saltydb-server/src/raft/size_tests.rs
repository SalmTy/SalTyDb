//! Tests of what a command weighs and of the ones that are not cut.

use super::*;

/// A transaction's write sent to the catalog with what its ids meant
/// weighs its cells, as the write does by itself: a large one is cut
/// into pieces. (It weighed one operation, and went as one entry
/// whatever its size.)
#[test]
fn a_write_sent_with_what_its_ids_meant_weighs_its_cells() {
    use saltydb_core::{CellValue, CellWrite};
    let cells: Vec<CellWrite> =
        (0..5_000).map(|i| CellWrite { coords: vec![i, 0], value: CellValue::String(format!("c{i}")) }).collect();
    let write = Op::WriteCells { cube: "}ElementAttributes_Wide".into(), cells };
    let cmd = |op: Op| write_cmd(1, vec![op]);
    let alone = cmd(write.clone());
    let addressed = cmd(Op::Addressed { meant: Vec::new(), op: Box::new(write) });
    assert_eq!(addressed.weight(), alone.weight());
    assert!(addressed.pieces(4_096).is_some());
}

/// Writes into a sandbox, holds and a shard's prepared writes weigh
/// their cells, and a write sent with what its ids meant those too: a
/// large one is cut into pieces. (They weighed one operation each, and
/// went as one entry whatever their size.)
#[test]
fn writes_into_sandboxes_holds_and_prepared_writes_weigh_their_cells() {
    use saltydb_core::ops::{AddressedElement, NamedCells};
    use saltydb_core::{CellValue, CellWrite, ElementType};
    const N: u32 = 5_000;
    let cmd = |op: Op| write_cmd(1, vec![op]);
    let cells: Vec<CellWrite> =
        (0..N).map(|i| CellWrite { coords: vec![i, 0], value: CellValue::Number(f64::from(i)) }).collect();
    let sandbox = Op::SandboxWrite { owner: "ann".into(), name: "S".into(), cube: "Wide".into(), cells: cells.clone() };
    let holds = Op::SetHolds {
        user: "ann".into(),
        cube: "Wide".into(),
        change: saltydb_core::spread::HoldChange {
            action: saltydb_core::spread::HoldAction::Hold,
            cells: cells.iter().map(|c| c.coords.clone()).collect(),
        },
    };
    let prepared = Op::PrepareTx {
        txid: "t".into(),
        shard: 0,
        writes: vec![NamedCells {
            cube: "Wide".into(),
            cells: (0..N).map(|i| CellWrite { coords: vec![i, 0], value: CellValue::Number(1.0) }).collect(),
            add: false,
            clear: false,
            closes: false,
            held: false,
            made_ms: None,
            meant: Vec::new(),
        }],
    };
    for (what, op) in [("sandbox", sandbox), ("holds", holds), ("prepared", prepared)] {
        let c = cmd(op);
        assert_eq!(c.weight(), 1 + N as usize, "{what}");
        assert!(c.pieces(4_096).is_some());
    }
    let element =
        |i: u32| AddressedElement { id: i, name: format!("e{i}"), element_type: ElementType::Numeric, hierarchy: None };
    let meant = vec![(0..N).map(element).collect(), Vec::new()];
    let one = vec![CellWrite { coords: vec![0, 0], value: CellValue::Number(1.0) }];
    let write = Op::SandboxWrite { owner: "ann".into(), name: "S".into(), cube: "Wide".into(), cells: one };
    let c = cmd(Op::Addressed { meant, op: Box::new(write) });
    assert_eq!(c.weight(), 2 + N as usize);
    assert!(c.pieces(4_096).is_some());
}

/// A command of few operations and cells that is more bytes than an
/// entry holds is refused where it is cut or not, before it is
/// proposed: one operation with a long text, or a few cells of long
/// texts. (It went as one entry whatever its bytes, and the log
/// refused the append.) Within what an entry holds it goes as one
/// entry, as before; a command of many operations is cut whatever an
/// entry holds.
#[test]
fn a_command_of_few_operations_and_more_than_an_entry_holds_is_refused() {
    use saltydb_core::{CellValue, CellWrite};
    const ENTRY: usize = 100_000;
    let rules = |bytes: usize| write_cmd(1, vec![Op::SetRules { cube: "C".into(), rules: Some("x".repeat(bytes)) }]);
    let texts = |cells: u32, bytes: usize| {
        let cells = (0..cells).map(|i| CellWrite { coords: vec![i, 0], value: CellValue::String("x".repeat(bytes)) });
        write_cmd(1, vec![Op::WriteCells { cube: "C".into(), cells: cells.collect() }])
    };
    let written = |cmd: &Cmd| {
        let mut whole = Vec::new();
        ciborium::into_writer(cmd, &mut whole).unwrap();
        whole.len()
    };
    for (what, large, small) in
        [("a text", rules(ENTRY + 1), rules(ENTRY / 2)), ("cells", texts(3, 40_000), texts(3, 400))]
    {
        let bytes = written(&large);
        assert!(bytes > ENTRY && written(&small) < ENTRY, "{what}");
        match large.into_pieces(4_096, ENTRY) {
            Err(Whole::TooLarge(n)) => assert_eq!(n, bytes, "{what}"),
            other => panic!("{what}: {:?}", other.map(|p| p.of())),
        }
        assert!(matches!(small.into_pieces(4_096, ENTRY), Err(Whole::Entry(_))), "{what}");
    }
    // At what an entry holds exactly: one entry.
    let most = rules(ENTRY / 2);
    let bytes = written(&most);
    assert!(matches!(most.clone().into_pieces(4_096, bytes), Err(Whole::Entry(_))));
    assert!(matches!(most.into_pieces(4_096, bytes - 1), Err(Whole::TooLarge(_))));
    // Many operations: pieces, whatever an entry holds.
    let ops = (0..5_000).map(|i| Op::CreateDimension { name: format!("Wide{i}") }).collect();
    assert!(write_cmd(1, ops).into_pieces(4_096, 16).is_ok());
}
