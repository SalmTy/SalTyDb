//! Rights on one thread, asked for one user after another, of one model
//! after another: who is in which group, what a group has, and what rules read
//! to give a right are kept for the users of all groups, and none of it is
//! another model's, another database's or a transaction's that was undone.

use crate::kit::{clean, open, read, rules, write, Kit};
use saltydb_core::security::Principal;
use saltydb_core::{CellValue, CellWrite, ElementSpec, ElementType, Model, Op};

pub const SECURITY: &str = "}CellSecurity_X";

/// A text cell.
pub fn text(model: &Model, cube: &str, at: &[&str], value: &str) -> Op {
    let at: Vec<ElementSpec> = at.iter().map(|n| (*n).into()).collect();
    let coords = model.resolve(model.cube(cube).unwrap(), &at).unwrap();
    Op::WriteCells { cube: cube.into(), cells: vec![CellWrite { coords, value: CellValue::String(value.into()) }] }
}

pub fn join(model: &Model, user: &str, group: &str, is: bool) -> Op {
    text(model, "}ClientGroups", &[user, group], if is { group } else { "" })
}

/// Users with cell security on X, over all its dimensions.
pub fn secure(kit: &Kit, users: &[(&str, &[&str])]) {
    let mut groups: Vec<&str> = users.iter().flat_map(|u| u.1.iter().copied()).collect();
    groups.sort_unstable();
    groups.dedup();
    let mut ops: Vec<Op> = groups.iter().map(|g| Op::CreateGroup { name: (*g).into() }).collect();
    ops.push(Op::CreateCube { name: SECURITY.into(), dimensions: ["Q", "M", "}Groups"].map(String::from).into() });
    kit.run(ops);
    for (user, of) in users {
        enrol(kit, user, of);
    }
}

/// Makes a user of these groups.
fn enrol(kit: &Kit, user: &str, groups: &[&str]) {
    kit.run(vec![Op::CreateUser { name: user.into(), friendly_name: None, password_hash: None, enabled: true }]);
    let model = kit.db.model();
    kit.run(groups.iter().map(|g| join(&model, user, g, true)).collect());
}

/// Whether the user reads the cell of X, as a request of theirs is told.
pub fn may(model: &Model, user: &str, at: [&str; 2]) -> bool {
    let cube = model.cube("X").unwrap();
    let coords = model.resolve(cube, &at.map(ElementSpec::from)).unwrap();
    Principal::for_user(model, user).unwrap().cell_access(model, cube, &coords).is_ok()
}

const USERS: [(&str, &[&str]); 5] =
    [("kim", &["Crew"]), ("lee", &["Crew"]), ("ada", &["Deck"]), ("ben", &["Crew", "Deck"]), ("own", &["Own"])];

/// Which of `USERS` read a cell.
fn who(model: &Model, at: [&str; 2]) -> Vec<&'static str> {
    USERS.iter().map(|u| u.0).filter(|u| may(model, u, at)).collect()
}

/// `who`, on a thread that has done nothing before.
fn alone(kit: &Kit, at: [&'static str; 2]) -> Vec<&'static str> {
    let model = kit.db.model();
    std::thread::spawn(move || who(&model, at)).join().unwrap()
}

/// q1's v by a right written for each group, q2's by a rule that reads the
/// total of Y, q3's by one that reads a total over a cell round in a circle.
fn harbor(name: &str) -> Kit {
    let kit = open(name, &["q1", "q2", "q3"], &["X", "Y", "Ring"]);
    secure(&kit, &USERS);
    kit.run(vec![
        rules("Ring", "['w'] = N: ['w'];\n['v'] = N: IF(['w'] > 0, 9, 5);"),
        rules(
            SECURITY,
            "['q2','v'] = S: IF(DB('Y','QT','v') > 10, 'READ', 'NONE');\n\
             ['q3','v'] = S: IF(DB('Ring','QT','v') > 0, 'READ', 'READ');",
        ),
    ]);
    let model = kit.db.model();
    kit.run(vec![
        text(&model, SECURITY, &["q1", "v", "Crew"], "NONE"),
        text(&model, SECURITY, &["q1", "v", "Deck"], "READ"),
        text(&model, SECURITY, &["q1", "v", "Own"], "NONE"),
    ]);
    kit.put("Y", ["q1", "v"], 5.0);
    kit
}

const EVERYBODY: [&str; 5] = ["kim", "lee", "ada", "ben", "own"];

#[test]
fn users_of_the_same_groups_and_of_their_own_have_their_own_rights_in_turns() {
    let kit = harbor("Turns");
    for v in [5.0, 50.0, 6.0] {
        kit.put("Y", ["q1", "v"], v);
        let model = kit.db.model();
        assert_eq!(who(&model, ["q1", "v"]), ["ada", "ben"]);
        let open: &[&str] = if v > 10.0 { &EVERYBODY } else { &[] };
        assert_eq!(who(&model, ["q2", "v"]), open);
        // (Nobody's, whoever read the total before, for its value.)
        read(&model, "Ring", ["QT", "v"]);
        assert!(who(&model, ["q3", "v"]).is_empty());
        assert_eq!(who(&model, ["q1", "w"]), EVERYBODY);
        clean();
    }
}

/// A total a query left on the thread, of which it is not known whether it rests
/// on a cell without a value: a right does not take it for one that rests on
/// none. (Both at a snapshot, where such totals are kept.)
#[test]
fn a_total_kept_by_a_query_opens_no_right() {
    let kit = harbor("Kept");
    kit.run(vec![rules("X", "['w'] = N: DB('Ring','QT','v');")]);
    let model = kit.db.model();
    let cubes: Vec<_> = model.cubes().cloned().collect();
    let snapshot = saltydb_core::cube::Snapshot::take(&cubes);
    for _ in 0..2 {
        assert_eq!(read(&model, "X", ["q1", "w"]), 15.0);
        assert!(who(&model, ["q3", "v"]).is_empty());
    }
    drop(snapshot);
    clean();
}

/// Each change of a transaction that decides who reads what, asked by in the
/// transaction, and undone.
#[test]
fn rights_changed_by_a_transaction_rolled_back_are_nobodys() {
    type Change = (&'static str, fn(&Model) -> Vec<Op>, [&'static str; 2], &'static [&'static str]);
    let changes: [Change; 7] = [
        ("a membership", |m| vec![join(m, "kim", "Deck", true)], ["q1", "v"], &["kim", "ada", "ben"]),
        ("a membership taken", |m| vec![join(m, "ben", "Deck", false)], ["q1", "v"], &["ada"]),
        (
            "a right",
            |m| vec![text(m, SECURITY, &["q1", "v", "Crew"], "READ")],
            ["q1", "v"],
            &["kim", "lee", "ada", "ben"],
        ),
        ("a cell a rule reads", |m| vec![write(m, "Y", ["q2", "v"], 90.0)], ["q2", "v"], &EVERYBODY),
        ("a rule", |_| vec![rules(SECURITY, "['q2','v'] = S: 'READ';")], ["q2", "v"], &EVERYBODY),
        (
            "a weight",
            |_| {
                vec![Op::UpdateEdge {
                    dimension: "Q".into(),
                    hierarchy: String::new(),
                    parent: "QT".into(),
                    child: "q1".into(),
                    weight: 7.0,
                }]
            },
            ["q2", "v"],
            &EVERYBODY,
        ),
        ("the security", |_| vec![Op::DeleteCube { name: SECURITY.into() }], ["q3", "v"], &EVERYBODY),
    ];
    for (what, ops, at, inside) in changes {
        for read_before in [true, false] {
            let kit = harbor("Undone");
            let model = kit.db.model();
            let before = alone(&kit, at);
            if read_before {
                assert_eq!(who(&model, at), before, "{what}");
            }
            {
                let mut tx = kit.db.begin();
                tx.execute(ops(&model)).unwrap();
                // (A write of X, for which its cells are asked about.)
                tx.execute(vec![write(&tx.model(), "X", ["q1", "x"], 5.0)]).unwrap();
                assert_eq!(who(&tx.model(), at), inside, "{what}, in the transaction");
            }
            assert_ne!(before, inside, "{what}: it changes something");
            assert_eq!(who(&kit.db.model(), at), before, "{what}, undone, on this thread");
            assert_eq!(alone(&kit, at), before, "{what}, undone, on another");
            // (And committed, it is everybody's.)
            kit.run(ops(&kit.db.model()));
            assert_eq!(who(&kit.db.model(), at), inside, "{what}, committed");
            clean();
        }
    }
}

/// A cube's cell security goes with it: one made again under the name has the
/// rights written for it, however often either was written.
#[test]
fn the_security_of_a_cube_made_again_is_not_the_one_before() {
    let kit = harbor("Again");
    for round in 0..3 {
        assert_eq!(who(&kit.db.model(), ["q1", "v"]).is_empty(), round == 1);
        kit.run(vec![Op::DeleteCube { name: "X".into() }]);
        assert!(kit.db.model().cube(SECURITY).is_err());
        kit.run(vec![Op::CreateCube { name: "X".into(), dimensions: vec!["Q".into(), "M".into()] }]);
        assert_eq!(who(&kit.db.model(), ["q1", "v"]), EVERYBODY);
        kit.run(vec![Op::CreateCube {
            name: SECURITY.into(),
            dimensions: ["Q", "M", "}Groups"].map(String::from).into(),
        }]);
        let model = kit.db.model();
        let deck = if round == 0 { "NONE" } else { "READ" };
        kit.run(vec![
            text(&model, SECURITY, &["q1", "v", "Crew"], "NONE"),
            text(&model, SECURITY, &["q1", "v", "Deck"], deck),
            text(&model, SECURITY, &["q1", "v", "Own"], "NONE"),
        ]);
        clean();
    }
}

/// Two databases with the same users, groups and cubes, asked in turns.
#[test]
fn rights_are_those_of_the_database_asked() {
    let kits = [harbor("North"), harbor("South")];
    let model = kits[1].db.model();
    kits[1].run(vec![
        text(&model, SECURITY, &["q1", "v", "Crew"], "READ"),
        text(&model, SECURITY, &["q1", "v", "Deck"], "NONE"),
        text(&model, SECURITY, &["q1", "v", "Own"], "NONE"),
    ]);
    kits[0].run(vec![text(&kits[0].db.model(), SECURITY, &["q1", "v", "Own"], "NONE")]);
    for round in 0..4 {
        for (n, kit) in kits.iter().enumerate() {
            kit.put("Y", ["q1", "v"], if round % 2 == n { 50.0 } else { 5.0 });
        }
        for (n, kit) in kits.iter().enumerate() {
            let model = kit.db.model();
            assert_eq!(who(&model, ["q1", "v"]), [&["ada", "ben"][..], &["kim", "lee", "ben"]][n], "round {round}");
            let open: &[&str] = if round % 2 == n { &EVERYBODY } else { &[] };
            assert_eq!(who(&model, ["q2", "v"]), open, "round {round}, {n}");
        }
        clean();
    }
}

/// A user deleted and made again, and one whose group is, between two requests.
#[test]
fn a_user_or_a_group_made_again_has_nothing_of_the_one_before() {
    let kit = harbor("People");
    kit.run(vec![
        Op::AddElement {
            dimension: "Q".into(),
            hierarchy: String::new(),
            name: "q4".into(),
            element_type: ElementType::Numeric,
        },
        Op::CreateGroup { name: "Shore".into() },
    ]);
    let ask = || who(&kit.db.model(), ["q1", "v"]);
    assert_eq!(ask(), ["ada", "ben"]);
    kit.run(vec![Op::DeleteUser { name: "ada".into() }]);
    enrol(&kit, "ada", &["Crew"]);
    assert_eq!(ask(), ["ben"]);
    kit.run(vec![Op::DeleteGroup { name: "Deck".into() }]);
    kit.run(vec![Op::CreateGroup { name: "Deck".into() }]);
    // (Ben, of the crew alone now; nobody of the new deck, which has no right.)
    assert!(ask().is_empty());
    let model = kit.db.model();
    kit.run(vec![join(&model, "ada", "Deck", true), join(&model, "ada", "Crew", false)]);
    assert_eq!(ask(), ["ada"], "a cell no right of theirs restricts");
    clean();
}

/// What a group has on the i-th of many cells, the other way round in the
/// second database.
fn given(group: &str, i: usize, turned: bool) -> bool {
    let read = match group {
        "Crew" => i % 2 == 1,
        "Deck" => i.is_multiple_of(3),
        _ => !i.is_multiple_of(5),
    };
    read != turned
}

/// Which of many cells the user reads, asked by one request.
fn mask(model: &Model, user: &str, cells: &[Vec<u32>]) -> Vec<bool> {
    let p = Principal::for_user(model, user).unwrap();
    let rights = p.cell_security(model, model.cube("X").unwrap());
    cells.iter().map(|k| rights.as_ref().is_none_or(|r| r.level(k).is_none_or(|l| l.can_read()))).collect()
}

/// As many rights as have them kept in order by group, and the rights of sets
/// of groups put together: of users who share groups and of one with a group of
/// their own, in turns and at once, in two databases of the same names, before,
/// in and after a transaction that is rolled back and one that is not.
#[test]
fn many_rights_kept_by_group_are_each_users_and_each_databases_own() {
    const MANY: usize = 700;
    let names: Vec<String> = (0..MANY).map(|i| format!("q{i}")).collect();
    let leaves: Vec<&str> = names.iter().map(String::as_str).collect();
    let groups = ["Crew", "Deck", "Own"];
    let write = |model: &Model, group: &str, turned: bool| {
        let cube = model.cube(SECURITY).unwrap();
        let cell = |i: usize| CellWrite {
            coords: model.resolve(cube, &[leaves[i].into(), "v".into(), group.into()]).unwrap(),
            value: CellValue::String(if given(group, i, turned) { "READ" } else { "NONE" }.into()),
        };
        Op::WriteCells { cube: SECURITY.into(), cells: (0..MANY).map(cell).collect() }
    };
    let kits = ["North", "South"].map(|name| {
        let kit = open(name, &leaves, &["X"]);
        secure(&kit, &USERS);
        kit
    });
    let want = |of: &[&str], turned: [bool; 3]| -> Vec<bool> {
        let any = |i: usize| of.iter().any(|g| given(g, i, turned[groups.iter().position(|x| x == g).unwrap()]));
        (0..MANY).map(any).collect()
    };
    let cells = kits.each_ref().map(|kit| {
        let model = kit.db.model();
        let cube = model.cube("X").unwrap();
        leaves.iter().map(|q| model.resolve(cube, &[(*q).into(), "v".into()]).unwrap()).collect::<Vec<_>>()
    });
    for (n, kit) in kits.iter().enumerate() {
        let model = kit.db.model();
        kit.run(groups.iter().map(|g| write(&model, g, n == 1)).collect());
    }
    let all = |what: &str, turned: [[bool; 3]; 2]| {
        // (Often enough for the rights to be kept.)
        for round in 0..4 {
            for (user, of) in USERS {
                for (n, kit) in kits.iter().enumerate() {
                    let got = mask(&kit.db.model(), user, &cells[n]);
                    assert_eq!(got, want(of, turned[n]), "{what}, round {round}: {user} in {n}");
                }
            }
        }
        clean();
        std::thread::scope(|s| {
            for (user, of) in USERS {
                for (n, kit) in kits.iter().enumerate() {
                    let (cells, want) = (&cells[n], want(of, turned[n]));
                    s.spawn(move || {
                        for _ in 0..5 {
                            assert_eq!(mask(&kit.db.model(), user, cells), want, "{user} in {n}, at once");
                        }
                    });
                }
            }
        });
    };
    let mut turned = [[false; 3], [true; 3]];
    all("as made", turned);
    {
        // (Crew's turned round, and Kim in Deck: in the transaction alone.)
        let mut tx = kits[0].db.begin();
        let model = tx.model();
        tx.execute(vec![write(&model, "Crew", true), join(&model, "kim", "Deck", true)]).unwrap();
        for _ in 0..4 {
            let got = mask(&tx.model(), "kim", &cells[0]);
            assert_eq!(got, want(&["Crew", "Deck"], [true, false, false]), "in the transaction");
            assert_eq!(mask(&tx.model(), "lee", &cells[0]), want(&["Crew"], [true, false, false]));
        }
    }
    all("undone", turned);
    kits[0].run(vec![write(&kits[0].db.model(), "Crew", true)]);
    turned[0][0] = true;
    all("turned round", turned);
}
