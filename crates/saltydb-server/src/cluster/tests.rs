use super::*;

/// The age of a leader's last acknowledgement by a majority is worked
/// out when it is asked for, from when that acknowledged request was
/// sent: the same published state reads older as time passes (a leader
/// whose consensus task is held up does not keep a fresh-looking lease).
/// A sole voter needs no acknowledgement; a node that is not it has none.
#[test]
fn a_leaders_acknowledgement_ages_as_it_is_read() {
    let members = |ids: &[NodeId]| {
        Arc::new(crate::raft::StoredMembership::new(
            None,
            openraft::Membership::new_with_defaults(vec![ids.iter().copied().collect()], ids.iter().copied()),
        ))
    };
    let mut m = openraft::RaftMetrics::<TypeConfig>::new_initial(1);
    m.membership_config = members(&[1, 2, 3]);
    assert_eq!(acknowledged_for(&m, 1), None, "none acknowledged yet");
    let at =
        <openraft::type_config::alias::InstantOf<TypeConfig> as openraft::Instant>::now() - Duration::from_millis(300);
    m.last_quorum_acked = Some(openraft::metrics::SerdeInstant::new(at));
    let first = acknowledged_for(&m, 1).unwrap();
    assert!(first >= Duration::from_millis(300), "{first:?}");
    std::thread::sleep(Duration::from_millis(60));
    let later = acknowledged_for(&m, 1).unwrap();
    assert!(later >= first + Duration::from_millis(60), "{first:?} then {later:?}");
    m.membership_config = members(&[1]);
    m.last_quorum_acked = None;
    assert_eq!(acknowledged_for(&m, 1), Some(Duration::ZERO));
    assert_eq!(acknowledged_for(&m, 2), None);
}

/// A message larger than a whole frame is written onto the connection
/// as it is encoded, with its length counted first; a message is read
/// from the connection as it arrives, and must be the whole frame.
#[test]
fn frames_are_written_and_read_as_they_go() {
    let cells: Vec<CellValue> = (0..20_000).map(|i| CellValue::Number(f64::from(i) + 0.5)).collect();
    let msg = Msg::CellsAt { cells: cells.clone(), positions: vec![(1, 2)] };
    let mut whole = Vec::new();
    write_frame(&mut whole, &msg, usize::MAX).unwrap();
    // Larger than a whole frame: written out twice, the same bytes.
    let mut streamed = Vec::new();
    write_frame(&mut streamed, &msg, 1_000).unwrap();
    // (Three bytes a value: as a list that named the kind of each, 17.)
    assert!(whole.len() > 40_000 && whole.len() < 80_000 && streamed == whole, "{} bytes", whole.len());
    let len = u32::from_le_bytes(whole[..4].try_into().unwrap()) as usize;
    assert_eq!(len, whole.len() - 4);
    // Read as it arrives, a few bytes at a time.
    struct Dribble<'a>(&'a [u8]);
    impl Read for Dribble<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(self.0.len()).min(7);
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }
    let mut r = Dribble(&whole[4..]);
    match decode_frame::<_, Msg>(&mut r, len, || None).unwrap() {
        Msg::CellsAt { cells: back, positions } => assert!(back == cells && positions == [(1, 2)]),
        other => panic!("{}", other.kind()),
    }
    // A frame longer than its message, one cut short, one that does not
    // decode: refused (the connection is then dropped).
    let mut longer = whole[4..].to_vec();
    longer.push(0);
    assert!(decode_frame::<_, Msg>(&mut Dribble(&longer), len + 1, || None).is_err());
    assert!(decode_frame::<_, Msg>(&mut Dribble(&whole[4..len]), len, || None).is_err());
    assert!(decode_frame::<_, Msg>(&mut Dribble(&[0xff; 64]), 64, || None).is_err());
    // Nothing more of the connection than the frame is read.
    let mut two = whole[4..].to_vec();
    two.extend_from_slice(b"next");
    let mut r = Dribble(&two);
    assert!(decode_frame::<_, Msg>(&mut r, len, || None).is_ok());
    assert_eq!(r.0, b"next");
    // A wait given up while the frame comes says why.
    struct Silent;
    impl Read for Silent {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(ErrorKind::WouldBlock, "nothing yet"))
        }
    }
    let e = decode_frame::<_, Msg>(&mut Silent, 10, || Some(io_err("the leader changed"))).unwrap_err();
    assert!(e.to_string().contains("the leader changed"), "{e}");
}

/// A peer that stops halfway through a frame, on a connection with a
/// read timeout (a handshake), fails the read when the timeout runs
/// out: the thread is not held for good.
#[test]
fn a_frame_stopped_halfway_times_out() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let peer = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        // The first half of a message that decodes, then nothing.
        let msg = Msg::CellsAt { cells: vec![CellValue::Number(1.5); 100], positions: Vec::new() };
        let mut frame = Vec::new();
        write_frame(&mut frame, &msg, usize::MAX).unwrap();
        s.write_all(&frame[..frame.len() / 2]).unwrap();
        std::thread::sleep(Duration::from_secs(5));
    });
    let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
    s.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(read_msg(&mut s).is_err());
    });
    assert_eq!(rx.recv_timeout(Duration::from_secs(3)), Ok(true));
    peer.join().unwrap();
}

/// Places of cells and leaves go as one block of ids each, and come
/// back as they went; blocks that do not divide into places are
/// refused as they are read.
#[test]
fn places_of_cells_go_as_one_block() {
    let coords = Places::of(&[vec![1, 2, 3], vec![4, 5, 6]]).unwrap();
    let msg = Msg::ReadCells { db: "D".into(), cube: "C".into(), coords: coords.clone(), sandbox: None, catalog: 7 };
    let mut buf = Vec::new();
    ciborium::into_writer(&msg, &mut buf).unwrap();
    match ciborium::from_reader::<Msg, _>(&buf[..]).unwrap() {
        Msg::ReadCells { coords: back, .. } => assert_eq!(back, coords),
        other => panic!("{other:?}"),
    }
    let leaves = vec![(vec![1, 2], 1.5), (vec![3, 4], -2.0)];
    let msg = Msg::LeavesAt { leaves: LeafCells::of(&leaves, 2).unwrap(), positions: vec![] };
    let mut buf = Vec::new();
    ciborium::into_writer(&msg, &mut buf).unwrap();
    match ciborium::from_reader::<Msg, _>(&buf[..]).unwrap() {
        Msg::LeavesAt { leaves: back, .. } => assert_eq!(back.into_pairs(), leaves),
        other => panic!("{other:?}"),
    }
    // A block cut short (five ids of places three wide) is refused.
    #[derive(Serialize)]
    struct Raw {
        width: u32,
        #[serde(with = "saltydb_core::columns::whole")]
        ids: Vec<u32>,
    }
    let mut buf = Vec::new();
    ciborium::into_writer(&Raw { width: 3, ids: vec![1, 2, 3, 4, 5] }, &mut buf).unwrap();
    assert!(ciborium::from_reader::<Places, _>(&buf[..]).is_err());
    // (Six ids of places three wide, by the same hand, are read.)
    let mut buf = Vec::new();
    ciborium::into_writer(&Raw { width: 3, ids: vec![1, 2, 3, 4, 5, 6] }, &mut buf).unwrap();
    assert_eq!(ciborium::from_reader::<Places, _>(&buf[..]).unwrap().len(), 2);
}

/// What a message's cells are written as before nodes spoke wire version
/// 2: lists (a mirror of the messages by their names, for the tests).
#[derive(Serialize)]
enum Listed {
    CellsAt { cells: Vec<CellValue>, positions: Vec<(u32, u64)> },
    LeavesAt { leaves: ListedLeaves, positions: Vec<(u32, u64)> },
    ReadCells { db: String, cube: String, coords: ListedPlaces, sandbox: Option<SandboxAt>, catalog: u64 },
    CellPage(Vec<(Vec<ElementId>, ciborium::Value)>),
}

/// A page's cells as pairs of their ids and a bare number or text.
fn listed_page(cells: &[saltydb_core::CellWrite]) -> Vec<(Vec<ElementId>, ciborium::Value)> {
    let bare = |v: &CellValue| match v {
        CellValue::Number(n) => ciborium::Value::Float(*n),
        CellValue::String(s) => ciborium::Value::Text(s.clone()),
    };
    cells.iter().map(|c| (c.coords.clone(), bare(&c.value))).collect()
}

#[derive(Serialize)]
struct ListedPlaces {
    width: u32,
    ids: Vec<u32>,
}

#[derive(Serialize)]
struct ListedLeaves {
    places: ListedPlaces,
    values: Vec<f64>,
}

fn framed<T: Serialize>(msg: &T) -> Vec<u8> {
    let mut frame = Vec::new();
    write_frame(&mut frame, msg, usize::MAX).unwrap();
    frame
}

fn unframed(frame: &[u8]) -> Result<Msg> {
    decode_frame::<_, Msg>(&mut &frame[4..], frame.len() - 4, || None)
}

/// The cells of the messages between nodes go as columns of bytes and a
/// page of a cube as a column of its cells: each comes back as it went, bit for bit
/// (none, one, and more than a piece of a column; numbers of every kind,
/// texts among them), written whole or as it goes; and the same messages
/// with their cells as lists, as nodes of wire version 1 wrote them, are
/// refused.
#[test]
fn the_cells_of_messages_go_as_columns_and_lists_are_refused() {
    use saltydb_core::CellWrite;
    let number = |i: usize| match i % 7 {
        0 => 0.0,
        1 => -0.0,
        2 => ((i * 7919) % 10_000_000) as f64 / 100.0,
        3 => (i % 5000) as f64,
        4 => 1.0 / (i as f64 + 3.0),
        5 => f64::from_bits(0x7ff8_0000_0000_0000 | i as u64),
        _ => f64::NEG_INFINITY,
    };
    let place =
        |i: usize| vec![(i % 50) as ElementId, ((i * 7) % 2000) as ElementId, ((i * 13) % 100_000) as ElementId];
    let bits = |v: &CellValue| match v {
        CellValue::Number(n) => (n.to_bits(), String::new()),
        CellValue::String(s) => (u64::MAX, s.clone()),
    };
    let both_ways = |msg: &Msg| {
        let whole = framed(msg);
        let mut streamed = Vec::new();
        write_frame(&mut streamed, msg, 100).unwrap();
        assert!(streamed == whole, "{}: written as it goes, other bytes", msg.kind());
        for cut in [4, 5, whole.len() / 2, whole.len() - 1] {
            assert!(unframed(&whole[..cut.min(whole.len() - 1)]).is_err(), "{} cut at {cut}", msg.kind());
        }
        (unframed(&whole).unwrap(), whole.len() - 4)
    };
    for count in [0usize, 1, 2, 499, 500, 501, 20_000] {
        // The values of cells read, a text every tenth.
        let cells: Vec<CellValue> = (0..count)
            .map(|i| if i % 10 == 3 { CellValue::String(format!("note {i}")) } else { CellValue::Number(number(i)) })
            .collect();
        let (back, _) = both_ways(&Msg::CellsAt { cells: cells.clone(), positions: vec![(1, 2)] });
        match back {
            Msg::CellsAt { cells: back, positions } => {
                assert!(positions == [(1, 2)] && back.len() == count);
                assert!(back.iter().map(bits).eq(cells.iter().map(bits)), "{count} values");
            }
            other => panic!("{}", other.kind()),
        }
        assert!(unframed(&framed(&Listed::CellsAt { cells, positions: vec![(1, 2)] })).is_err(), "{count} listed");
        // Leaves: places and numbers.
        let leaves: Vec<(Vec<ElementId>, f64)> = (0..count).map(|i| (place(i), number(i))).collect();
        let (back, _) = both_ways(&Msg::LeavesAt { leaves: LeafCells::of(&leaves, 3).unwrap(), positions: vec![] });
        match back {
            Msg::LeavesAt { leaves: back, .. } => {
                let back = back.into_pairs();
                assert_eq!(back.len(), count);
                for ((k, v), (bk, bv)) in leaves.iter().zip(&back) {
                    assert!(k == bk && v.to_bits() == bv.to_bits());
                }
            }
            other => panic!("{}", other.kind()),
        }
        let ids: Vec<u32> = leaves.iter().flat_map(|(k, _)| k.clone()).collect();
        let listed = Listed::LeavesAt {
            leaves: ListedLeaves {
                places: ListedPlaces { width: 3, ids: ids.clone() },
                values: leaves.iter().map(|l| l.1).collect(),
            },
            positions: vec![],
        };
        assert!(unframed(&framed(&listed)).is_err(), "{count} leaves listed");
        // The places of cells asked for.
        let rows: Vec<Vec<ElementId>> = (0..count).map(place).collect();
        let coords = Places::of(&rows).unwrap();
        let ask =
            Msg::ReadCells { db: "D".into(), cube: "C".into(), coords: coords.clone(), sandbox: None, catalog: 7 };
        match both_ways(&ask).0 {
            Msg::ReadCells { coords: back, catalog: 7, .. } => assert_eq!(back, coords),
            other => panic!("{}", other.kind()),
        }
        let listed = Listed::ReadCells {
            db: "D".into(),
            cube: "C".into(),
            coords: ListedPlaces { width: if count == 0 { 0 } else { 3 }, ids },
            sandbox: None,
            catalog: 7,
        };
        assert!(unframed(&framed(&listed)).is_err(), "{count} places listed");
        // A page of a cube.
        let page: Vec<CellWrite> = (0..count)
            .map(|i| CellWrite {
                coords: place(i),
                value: if i % 10 == 3 { CellValue::String(format!("note {i}")) } else { CellValue::Number(number(i)) },
            })
            .collect();
        match both_ways(&Msg::CellPage(page.clone())).0 {
            Msg::CellPage(back) => {
                assert_eq!(back.len(), count);
                for (b, c) in back.iter().zip(&page) {
                    assert!(b.coords == c.coords && bits(&b.value) == bits(&c.value));
                }
            }
            other => panic!("{}", other.kind()),
        }
        assert!(unframed(&framed(&Listed::CellPage(listed_page(&page)))).is_err(), "a page of {count} listed");
    }
    // What they take: amounts in cents, 20,000 of them.
    let cents = |i: usize| ((i * 7919) % 10_000_000) as f64 / 100.0;
    let cells: Vec<CellValue> = (0..20_000).map(|i| CellValue::Number(cents(i))).collect();
    let (_, bytes) = both_ways(&Msg::CellsAt { cells, positions: vec![] });
    // (16.8 bytes a value as a list that named each value's kind.)
    assert!(bytes < 20_000 * 5, "{bytes} bytes for 20,000 amounts");
    let leaves: Vec<(Vec<ElementId>, f64)> = (0..20_000).map(|i| (place(i), cents(i))).collect();
    let (_, bytes) = both_ways(&Msg::LeavesAt { leaves: LeafCells::of(&leaves, 3).unwrap(), positions: vec![] });
    // (20.2 bytes a leaf as two lists.)
    assert!(bytes < 20_000 * 11, "{bytes} bytes for 20,000 leaves");
    let page: Vec<CellWrite> =
        (0..20_000).map(|i| CellWrite { coords: place(i), value: CellValue::Number(cents(i)) }).collect();
    let (_, bytes) = both_ways(&Msg::CellPage(page));
    // (22.2 bytes a cell as a list of pairs.)
    assert!(bytes < 20_000 * 11, "{bytes} bytes for a page of 20,000 cells");
}

/// A page of a cube with a piece of its cells damaged on the way is an
/// error of the request, not cells: its frame is refused as it is read.
#[test]
fn a_damaged_page_of_a_cube_is_an_error() {
    use saltydb_core::CellWrite;
    let page: Vec<CellWrite> =
        (0..100).map(|i| CellWrite { coords: vec![i, i + 1], value: CellValue::Number(f64::from(i)) }).collect();
    let frame = framed(&Msg::CellPage(page.clone()));
    let Msg::CellPage(back) = unframed(&frame).unwrap() else { panic!("a page") };
    assert_eq!(back, page);
    // The piece of its cells one byte shorter, in a frame that says so.
    #[derive(Serialize)]
    enum ByHand {
        CellPage(ciborium::Value),
    }
    let ciborium::Value::Map(msg) = ciborium::from_reader::<ciborium::Value, _>(&frame[4..]).unwrap() else {
        panic!("a message is a map of its name")
    };
    let ciborium::Value::Array(mut parts) = msg[0].1.clone() else { panic!("a page is a column") };
    assert_eq!(unframed(&framed(&ByHand::CellPage(ciborium::Value::Array(parts.clone())))).unwrap().kind(), "CellPage");
    let ciborium::Value::Bytes(piece) = &mut parts[1] else { panic!("a piece is bytes") };
    piece.pop();
    let e = unframed(&framed(&ByHand::CellPage(ciborium::Value::Array(parts)))).unwrap_err();
    assert!(e.to_string().contains("cell frame truncated"), "{e}");
}

pub(super) fn handshake_config(node: &str, secret: &str) -> ClusterConfig {
    let cfg = crate::config::Config::from_json(&format!(
        r#"{{"Cluster":{{"NodeId":"{node}","CatalogNode":"a","Secret":"{secret}","Nodes":[{{"Id":"a","Address":"127.0.0.1:1"}},{{"Id":"b","Address":"127.0.0.1:2"}}]}},
                "Databases":[{{"Name":"P","Storage":{{"DataDirectory":"x"}}}}]}}"#
    ))
    .unwrap();
    cfg.cluster.unwrap()
}

/// Founds cluster 1 on this node, with the others of its list told nothing.
/// It sets up its shards alone.
pub(super) fn founded_alone(registry: &Arc<crate::server::Registry>, cluster: &Arc<Cluster>) {
    let _ = cluster.registry.set(Arc::downgrade(registry));
    let databases: Vec<Arc<Database>> = registry.databases().cloned().collect();
    let m = cluster.listed(1);
    let number = m.id_of(&cluster.config().node_id).unwrap();
    let founds = m.shards_of(number).into_iter().map(Some).chain([None]).collect();
    cluster.write_down(&databases, number, &m, false, &founds).unwrap();
}

/// Node `a` of a cluster of `nodes` (ids, `a` first) with `shards`
/// shards of one replica each, and its database `P` in `dir`, given its
/// databases as the peer service is when it starts.
pub(super) fn registry(
    dir: &std::path::Path,
    shards: u32,
    nodes: &[&str],
    secret: &str,
) -> (Arc<crate::server::Registry>, Arc<Cluster>) {
    let registry = Arc::new(crate::server::Registry::open(&config_of(dir, shards, nodes, secret)).unwrap());
    let cluster = registry.cluster().unwrap().clone();
    founded_alone(&registry, &cluster);
    (registry, cluster)
}

/// The configuration of `registry`.
pub(super) fn config_of(dir: &std::path::Path, shards: u32, nodes: &[&str], secret: &str) -> crate::config::Config {
    let data = dir.join("p").to_string_lossy().replace('\\', "/");
    let nodes: Vec<String> =
        nodes.iter().enumerate().map(|(i, n)| format!(r#"{{"Id":"{n}","Address":"127.0.0.1:{}"}}"#, i + 1)).collect();
    crate::config::Config::from_json(&format!(
        r#"{{"Cluster":{{"NodeId":"a","CatalogNode":"a","Secret":"{secret}","Shards":{shards},"Replicas":1,"Nodes":[{}]}},
                "Databases":[{{"Name":"P","Storage":{{"DataDirectory":"{data}","SyncMode":"Never"}}}}]}}"#,
        nodes.join(",")
    ))
    .unwrap()
}

/// A member the catalog saved at an address of another machine (added
/// by `AddNode` while it was allowed) is not spoken to in clear by a
/// node whose configuration has neither `Tls` nor `AllowUnencrypted`:
/// the connection is refused before anything is sent.
#[test]
fn a_saved_member_on_another_machine_is_not_spoken_to_in_clear() {
    let cluster = Cluster::new(handshake_config("a", "a-secret-nobody-guesses-however-long"));
    let mut m = cluster.membership();
    m.nodes.push(MemberNode { id: 9, name: "far".into(), address: "192.0.2.7:7101".into() });
    cluster.apply_membership(&m);
    let peer = cluster.peers.read().get(&9).cloned().expect("the saved member is a peer");
    let refused = cluster.connect(&peer).err().expect("refused").to_string();
    assert!(refused.contains("Cluster.Tls") && refused.contains("192.0.2.7:7101"), "{refused}");
    // (One on this machine is tried as before.)
    let near = cluster.peers.read().get(&2).cloned().unwrap();
    let tried = cluster.connect(&near).err().map(|e| e.to_string()).unwrap_or_default();
    assert!(!tried.contains("Cluster.Tls"), "{tried}");
}

/// A node whose name does not resolve in time is not reached, within the
/// time a connection is given: the lookup has no limit of its own (a node
/// taken off its network: 16 s, while every request to it waited, a leader
/// search of 10 s answered after 16), and the next attempt, the node taken
/// for down, waits a probe's time only.
#[test]
fn a_name_that_does_not_resolve_in_time_is_not_waited_for() {
    fn stalled(_: &str) -> std::io::Result<std::net::SocketAddr> {
        std::thread::sleep(Duration::from_secs(4));
        Err(std::io::Error::other("Temporary failure in name resolution"))
    }
    let cluster = Cluster::new(handshake_config("a", "a-secret-nobody-guesses-however-long"));
    let peer = Arc::new(Peer {
        barred: AtomicBool::new(false),
        number: 2,
        name: "b".into(),
        address: "localhost:2".into(),
        pool: Mutex::new(Vec::new()),
        down_until: Mutex::new(None),
        wire: Refused::default(),
        resolver: resolve::Resolver::new("localhost:2", stalled),
        listed: None,
        moved: AtomicBool::new(false),
    });
    cluster.peers.write().insert(2, peer.clone());
    let began = Instant::now();
    let e = cluster.call(2, &Msg::Clock, true, Wait::For(Duration::from_secs(1))).unwrap_err();
    assert!(matches!(e, Error::Cluster { sent: false, .. }), "{e}");
    assert!(began.elapsed() < CONNECT_TIMEOUT * 2, "the first attempt waited {:?}", began.elapsed());
    let began = Instant::now();
    assert!(cluster.connect(&peer).is_err());
    assert!(began.elapsed() < PROBE_TIMEOUT * 5, "the next attempt waited {:?}", began.elapsed());
}

/// A result sent to another node arrives as it was: the same axes,
/// tuple for tuple and flag for flag, with each member written once
/// however many tuples it is in; and one whose rows do not fit its
/// members is refused, not read wrongly.
#[test]
fn an_axis_travels_as_its_members_and_rows() {
    use saltydb_core::{mdx, DatabaseConfig, ElementType, Op};
    let dir = tempfile::tempdir().unwrap();
    let mut c = DatabaseConfig::in_dir("W", dir.path());
    c.storage.sync_mode = saltydb_core::config::SyncMode::Never;
    let db = saltydb_core::Database::open(c).unwrap();
    let mut ops = Vec::new();
    for (d, n) in [("Berth", 200usize), ("Tide", 100), ("Gauge", 1)] {
        ops.push(Op::CreateDimension { name: d.into() });
        for i in 0..n {
            ops.push(Op::AddElement {
                dimension: d.into(),
                hierarchy: String::new(),
                name: format!("{d} number {i}"),
                element_type: ElementType::Numeric,
            });
        }
    }
    ops.push(Op::CreateCube {
        name: "Moorings".into(),
        dimensions: vec!["Berth".into(), "Tide".into(), "Gauge".into()],
    });
    db.execute(ops).unwrap();
    let model = db.model();
    let q = mdx::parse_query(concat!(
        "SELECT {[Gauge].[Gauge].[Gauge number 0]} ON 0,              {",
        saltydb_core::name_prefix!(),
        "SUBSETALL([Berth].[Berth])} * {",
        saltydb_core::name_prefix!(),
        "SUBSETALL([Tide].[Tide])} ON 1 FROM [Moorings]"
    ))
    .unwrap();
    let result = mdx::execute(&model, &q, mdx::MdxOptions::default(), &mdx::AllowAll).unwrap();
    let shape = |r: &CellsetResult| -> Vec<Vec<Vec<(String, i64, i64, i64)>>> {
        r.axes
            .iter()
            .map(|a| {
                a.tuples
                    .iter()
                    .map(|t| {
                        t.iter()
                            .map(|m| (m.unique_name.to_string(), m.ordinal, m.display_info(), m.display_info_above()))
                            .collect()
                    })
                    .collect()
            })
            .collect()
    };
    let before = shape(&result);
    assert_eq!(before[1].len(), 20_000);
    // (What the axes took with every member of every tuple written
    // out, as they were sent before: for the figure alone.)
    if std::env::var_os("SALTYDB_WIRE_SIZES").is_some() {
        #[derive(Serialize)]
        struct Whole {
            dimension: String,
            hierarchy: String,
            element: Option<ElementId>,
            name: String,
            unique_name: String,
            ordinal: i64,
            weight: f64,
            display_info: i64,
            display_info_above: i64,
            attributes_only: Option<Vec<String>>,
        }
        let whole: Vec<Vec<Vec<Whole>>> = result
            .axes
            .iter()
            .map(|a| {
                a.tuples
                    .iter()
                    .map(|t| {
                        t.iter()
                            .map(|m| Whole {
                                dimension: m.dimension.name().to_string(),
                                hierarchy: (&*m.hierarchy).into(),
                                element: m.element,
                                name: (&*m.name).into(),
                                unique_name: (&*m.unique_name).into(),
                                ordinal: m.ordinal,
                                weight: m.weight,
                                display_info: m.display_info(),
                                display_info_above: m.display_info_above(),
                                attributes_only: None,
                            })
                            .collect()
                    })
                    .collect()
            })
            .collect();
        let mut bytes = Vec::new();
        ciborium::into_writer(&whole, &mut bytes).unwrap();
        println!("the same with every member of every tuple written out: {} bytes", bytes.len());
    }
    let wire = WireCellset::from(result);
    assert_eq!(wire.axes[1].members.len(), 300, "each member once");
    let mut bytes = Vec::new();
    ciborium::into_writer(&wire.axes, &mut bytes).unwrap();
    // (Every member of every tuple written out in full, these axes were
    // 7.2 MB; 0.2 MB now.)
    assert!(bytes.len() < 400_000, "{} bytes for two axes", bytes.len());
    if std::env::var_os("SALTYDB_WIRE_SIZES").is_some() {
        println!("axes of 20,000 tuples of two members out of 300: {} bytes", bytes.len());
    }
    let back = wire.into_result(&model).unwrap();
    assert_eq!(shape(&back), before);
    // Rows that name a member the axis does not carry, or are cut short.
    let mut broken = WireCellset::from(mdx::execute(&model, &q, mdx::MdxOptions::default(), &mdx::AllowAll).unwrap());
    broken.axes[1].places[0] = 300;
    assert!(broken.into_result(&model).is_err());
    let mut short = WireCellset::from(mdx::execute(&model, &q, mdx::MdxOptions::default(), &mdx::AllowAll).unwrap());
    short.axes[1].places.pop();
    assert!(short.into_result(&model).is_err());
}

/// Nodes prove the secret to each other without sending it; a node
/// that does not know it is refused, and a node sent to an address
/// where something else answers gives nothing of it away (security M3).
#[test]
fn the_secret_is_proven_not_sent() {
    const SECRET: &str = "a-secret-nobody-guesses-however-long";
    let serve_one = |cluster: Arc<Cluster>| {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut s = Wire::Plain(s);
            admit(&mut s, &cluster, Instant::now() + HANDSHAKE_DEADLINE).is_some()
        });
        (addr, t)
    };
    let reached = Cluster::new(handshake_config("a", SECRET));
    // A member with the secret.
    let (addr, t) = serve_one(reached.clone());
    let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    assert!(introduce(&mut s, &handshake_config("b", SECRET), NODE_A).is_ok());
    assert!(t.join().unwrap());
    // A member with another secret: refused, and it learns so.
    let (addr, t) = serve_one(reached.clone());
    let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    assert!(matches!(
        introduce(&mut s, &handshake_config("b", "another-secret-entirely-and-as-long"), NODE_A),
        Err(Introduced::Refused(_))
    ));
    assert!(!t.join().unwrap());
    // Another message where the handshake begins: refused.
    let (addr, t) = serve_one(reached.clone());
    let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write_msg(&mut s, &Msg::Clock).unwrap();
    assert!(!t.join().unwrap());

    // Something else answering: it hears the node's name and a random
    // number, and gets no proof of the secret.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let impostor = std::thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        let mut s = Wire::Plain(s);
        let mut heard = Vec::new();
        let mut told = [0u8; 8];
        s.read_exact(&mut told).unwrap();
        assert_eq!(version_of(&told), Some(WIRE_VERSION));
        s.write_all(&opening(WIRE_VERSION)).unwrap();
        let greet = read_hello(&mut s).unwrap().unwrap();
        heard.push(format!("{greet:?}"));
        write_hello(&mut s, &Hello::Prove { nonce: vec![7; 32], mac: vec![0; 32] }).unwrap();
        s.set_read_timeout(Some(Duration::from_millis(500))).unwrap();
        let mut rest = Vec::new();
        let _ = s.read_to_end(&mut rest);
        heard.push(String::from_utf8_lossy(&rest).into_owned());
        heard
    });
    let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    assert!(matches!(introduce(&mut s, &handshake_config("b", SECRET), NODE_A), Err(Introduced::Refused(_))));
    drop(s);
    let heard = impostor.join().unwrap();
    assert!(heard[0].starts_with("Greet"), "{heard:?}");
    assert!(heard.iter().all(|h| !h.contains(SECRET)) && heard[1].is_empty(), "{heard:?}");

    // A connection that sends its handshake slowly is let go.
    let (addr, t) = serve_one(reached);
    let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
    let started = Instant::now();
    let dribble = std::thread::spawn(move || {
        for b in 64u32.to_le_bytes() {
            if s.write_all(&[b]).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
        s
    });
    assert!(!t.join().unwrap());
    assert!(started.elapsed() < HANDSHAKE_DEADLINE + Duration::from_secs(2), "{:?}", started.elapsed());
    drop(dribble.join().unwrap());
}

/// A shard's group is started once however many ask for it at once (a
/// node given a shard asked as the membership was applied and as the
/// first entry came: two groups wrote the same files, and one renamed
/// the other's vote away), and an entry for a shard the database does
/// not hold yet starts no group.
#[test]
fn a_group_is_started_once_and_only_for_a_shard_held() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 2, &["a", "b"], "0123456789abcdef0123456789abcdef");
    let held = cluster.membership().shards_of(cluster.me());
    assert_eq!(held.len(), 1, "{held:?}");
    let (mine, other) = (held[0], 1 - held[0]);
    let db = registry.get("P").unwrap().clone();

    // The shard of another node: refused, nothing started.
    let Err(e) = raft_for(&cluster, "P", Some(other), 1) else { panic!("another node's shard started here") };
    assert!(e.to_string().contains("not held here yet"), "{e}");
    assert!(cluster.raft("P", Some(other)).is_none());

    // Its own shard, asked for by many at once: one group, which elects
    // itself (a vote saved) and keeps running.
    let dir_of = crate::raft::group_dir(&db, Some(mine));
    let gate = std::sync::Barrier::new(8);
    std::thread::scope(|s| {
        for _ in 0..8 {
            let (cluster, db, gate) = (&cluster, &db, &gate);
            s.spawn(move || {
                gate.wait();
                start_group(cluster, db, Some(mine), None).unwrap();
            });
        }
    });
    // (An entry for it now finds the group there.)
    drop(raft_for(&cluster, "P", Some(mine), 1).unwrap());
    assert_eq!(started_at(&dir_of), 1, "groups started on the same files");
    let raft = cluster.raft("P", Some(mine)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let m = raft.metrics().borrow_watched().clone();
        assert!(m.running_state.is_ok(), "{:?}", m.running_state);
        if m.current_leader == Some(cluster.me()) {
            break;
        }
        assert!(Instant::now() < deadline, "no leader: {m:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(registry);
}

/// A read routed to the leader of a shard's group that finds this node
/// the leader (elected while the read was routed: a node started again
/// won its group back) is answered here: it went from member to member,
/// each naming this node, and gave up after the routing timeout with "no
/// leader". (Here the shard's only member; the cube asked for does not
/// exist, so the answer is the error this node's own handling gives.)
#[test]
fn a_read_routed_to_this_node_as_the_leader_is_answered_here() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 2, &["a", "b"], "0123456789abcdef0123456789abcdef");
    let mine = cluster.membership().shards_of(cluster.me())[0];
    let db = registry.get("P").unwrap().clone();
    start_group(&cluster, &db, Some(mine), None).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while cluster.leader_hint("P", Some(mine)) != Some(cluster.me()) {
        assert!(Instant::now() < deadline, "no leader");
        std::thread::sleep(Duration::from_millis(10));
    }
    let started = Instant::now();
    let e = cluster
        .read_cells_from("P", mine, "Nowhere", saltydb_core::places::Places::one(&[0]), None)
        .unwrap_err()
        .to_string();
    let leaves = cluster.leaf_cells("P", mine, "Nowhere", vec![0]).unwrap_err().to_string();
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    for e in [e, leaves] {
        assert!(e.contains("Nowhere") && !e.contains("no leader"), "{e}");
    }
    drop(registry);
}

/// A transfer of a snapshot whose piece was being written when the
/// leader gave up waiting and began another is not put back over that
/// one: the later transfer goes on with its files, the earlier one is
/// given up and its files removed.
#[test]
fn a_transfer_written_while_another_began_does_not_give_that_one_up() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 2, &["a", "b"], "0123456789abcdef0123456789abcdef");
    let groups = tempfile::tempdir().unwrap();
    let log = LogStore::open(groups.path(), saltydb_core::config::SyncMode::Never).unwrap();
    let transfer = |id: u64| {
        let data = log.receive_snapshot().unwrap();
        let (d, p) = data.received().unwrap();
        let files = (d.to_path_buf(), p.to_path_buf());
        Transfer { id, next: 4, data: Some(data), files, log: log.clone() }
    };
    let key = ("P".to_string(), Some(0));
    let (earlier, later) = (transfer(1), transfer(2));
    let (earlier_files, later_files) = (earlier.files.clone(), later.files.clone());
    // (The later one began, and wrote its first piece, while a piece of
    // the earlier one was being written.)
    cluster.receiving.lock().insert(key.clone(), later);
    let e = cluster.keep_receiving(key.clone(), earlier).unwrap_err().to_string();
    assert!(e.contains("given up for a later one"), "{e}");
    assert_eq!(cluster.receiving.lock().get(&key).map(|t| t.id), Some(2));
    assert!(later_files.0.exists(), "the later transfer's files are kept");
    assert!(!earlier_files.0.exists() && !earlier_files.1.exists(), "the earlier transfer's files are removed");
    // With none under way, a transfer is put back.
    cluster.receiving.lock().clear();
    assert!(!later_files.0.exists());
    cluster.keep_receiving(key.clone(), transfer(3)).unwrap();
    assert_eq!(cluster.receiving.lock().get(&key).map(|t| t.id), Some(3));
    cluster.receiving.lock().clear();
    drop(registry);
}

/// A group whose log holds entries until a snapshot's install is done
/// (its consensus runtime waits with them, minutes for a large shard)
/// refuses consensus messages at once: handed to it, each waited there
/// with a thread parked, as many as its leader tried again. The node
/// that stops refuses those entries without telling of a group stopped
/// by an error, and starts no group once it stops.
#[test]
fn a_group_waiting_for_an_install_refuses_messages_and_stops_quietly() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 2, &["a", "b"], "0123456789abcdef0123456789abcdef");
    let mine = cluster.membership().shards_of(cluster.me())[0];
    let db = registry.get("P").unwrap().clone();
    start_group(&cluster, &db, Some(mine), None).unwrap();
    let raft = cluster.raft("P", Some(mine)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let applied = loop {
        let m = raft.metrics().borrow_watched().clone();
        if let Some(applied) = m.last_applied.filter(|_| m.current_leader == Some(cluster.me())) {
            break applied;
        }
        assert!(Instant::now() < deadline, "no leader: {m:?}");
        std::thread::sleep(Duration::from_millis(10));
    };
    let message = move || Msg::Append {
        db: "P".into(),
        group: Some(mine),
        req: AppendEntriesRequest {
            vote: openraft::Vote::new_committed(0, 9),
            prev_log_id: None,
            entries: Vec::new(),
            leader_commit: None,
        },
    };
    // (Taken at once while nothing is held.)
    assert!(handle(&cluster, message(), 1).is_ok());

    // A purge during an install, and a write after it: held.
    let log = cluster.logs.lock().get(&("P".to_string(), Some(mine))).unwrap().clone();
    log.defer_a_purge(applied).unwrap();
    let r = raft.clone();
    cluster.handle.spawn(async move {
        let _ = r.client_write(crate::raft::write_cmd(1, Vec::new())).await;
    });
    wait_for(|| log.holds_acks());
    // (Told by the flag kept beside the group, read without a lock.)
    let (_, held) = cluster.group("P", Some(mine)).unwrap();
    assert!(held.load(Ordering::Acquire));
    // Messages for it are refused at once, however many come (handed
    // to it, the first would wait as long as it does).
    let (tx, rx) = std::sync::mpsc::channel();
    let c = cluster.clone();
    std::thread::spawn(move || {
        let mut answers = Vec::new();
        for _ in 0..50 {
            let vote =
                Msg::Vote { db: "P".into(), group: Some(mine), req: VoteRequest::new(openraft::Vote::new(9, 9), None) };
            for m in [message(), vote] {
                answers.push(handle(&c, m, 1).map(|_| ()).map_err(|e| e.to_string()));
            }
        }
        let _ = tx.send(answers);
    });
    let answers = rx.recv_timeout(Duration::from_secs(5)).expect("a message handed to a waiting group waits with it");
    assert_eq!(answers.len(), 100);
    for a in answers {
        assert!(a.as_ref().is_err_and(|e| e.contains("until a snapshot's install is done")), "{a:?}");
    }

    // The node stops (its first steps): the entries held are refused,
    // the group ends with a storage error, and that is not told.
    cluster.stop.store(true, Ordering::Release);
    {
        let _starting = cluster.starting.lock();
        cluster.stop_logs();
    }
    assert!(!held.load(Ordering::Acquire), "a group that refused what it held still refuses messages");
    let of = crate::raft::group_dir(&db, Some(mine));
    wait_for(|| serve::WATCHED.lock().iter().any(|(dir, _)| *dir == of));
    let told = |dir: &std::path::Path, told: &Option<String>| dir == of && told.is_some();
    assert!(!serve::WATCHED.lock().iter().any(|(dir, t)| told(dir, t)), "a group stopped at a stop was told");
    // No group is started once it stops.
    let dir_of = crate::raft::group_dir(&db, Some(1 - mine));
    assert!(start_group(&cluster, &db, Some(1 - mine), None).is_err());
    assert_eq!(started_at(&dir_of), 0, "a group started on a node that stops");
    cluster.stop.store(false, Ordering::Release);
    cluster.stop();
    drop(registry);
}

pub(super) fn wait_for(what: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !what() {
        assert!(Instant::now() < deadline, "not in time");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A peer that has not shown the secret gets no more than a hello's
/// worth of memory: a larger first frame is refused before it is read.
#[test]
fn a_first_frame_is_small() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let sender = std::thread::spawn(move || {
        let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
        s.write_all(&((1u32 << 30) - 1).to_le_bytes()).unwrap();
        s
    });
    let (s, _) = listener.accept().unwrap();
    let mut s = Wire::Plain(s);
    let refused = read_hello_by(&mut s, Instant::now() + HANDSHAKE_DEADLINE).unwrap();
    assert!(refused.is_err_and(|e| e.to_string().contains("frame too large")));
    drop(sender.join().unwrap());
}

/// A cluster of one node that leads its catalog and its shard, with a
/// cube `K` on the shard.
pub(super) fn one_node_with_a_cube(
    dir: &std::path::Path,
) -> (Arc<crate::server::Registry>, Arc<Cluster>, Arc<Database>) {
    use saltydb_core::{ElementType, Op};
    let (registry, cluster) = registry(dir, 1, &["a"], "0123456789abcdef0123456789abcdef");
    let db = registry.get("P").unwrap().clone();
    for group in [None, Some(0)] {
        start_group(&cluster, &db, group, None).unwrap();
    }
    wait_for(|| [None, Some(0)].iter().all(|g| cluster.raft("P", *g).is_some_and(|raft| cluster.is_leader(&raft))));
    let element = |dimension: &str| Op::AddElement {
        dimension: dimension.into(),
        hierarchy: String::new(),
        name: "x".into(),
        element_type: ElementType::Numeric,
    };
    db.execute(vec![Op::CreateDimension { name: "D".into() }, element("D")]).unwrap();
    db.execute(vec![Op::CreateDimension { name: "M".into() }, element("M")]).unwrap();
    db.execute(vec![Op::CreateCube { name: "K".into(), dimensions: vec!["D".into(), "M".into()] }]).unwrap();
    assert_eq!(db.model().cube("K").unwrap().shard(), 0);
    (registry, cluster, db)
}

/// A member of a group that was shut down while it applied an entry is
/// not started again before that entry is done with: the consensus library
/// ends a member without waiting for what it has begun to apply, and the
/// member started beside it on the same files found one of the other's
/// gone, on which its group stopped on the node for good (a node that
/// joined the cluster again never caught up with a shard). It starts once
/// the entry is applied, and goes on after it. (Here the entry waits for a
/// catalog change that is made last.)
#[test]
fn a_group_shut_down_while_it_applies_an_entry_is_started_again_only_after_it() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster, db) = one_node_with_a_cube(dir.path());
    let key = ("P".to_string(), Some(0));
    let raft = cluster.raft("P", Some(0)).unwrap();
    // (The leader's own first entry, after the members'.)
    wait_for(|| db.applied_lsn(Some(0)) == 1);
    let before = 1;
    let needs = db.last_lsn() + 1;
    let write = Change {
        timestamp_us: 1,
        ops: Vec::new(),
        shard: Some(saltydb_core::ShardWrite { catalog_lsn: needs, incarnations: Vec::new() }),
        user: None,
    };
    let r = raft.clone();
    cluster.handle.spawn(async move {
        let _ = r.client_write(Cmd::Write(write)).await;
    });
    // (Committed: this node is the group's only member. Its state machine
    // has the entry, or is about to.)
    wait_for(|| raft.metrics().borrow_watched().last_log_index == Some(before + 1));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(db.applied_lsn(Some(0)), before, "the entry waits for the catalog");

    // Shut down as a member that left its group is (`retire_if_removed`).
    cluster.groups.write().remove(&key);
    cluster.logs.lock().remove(&key).unwrap().stop();
    cluster.run(async move { raft.shutdown().await }).unwrap().unwrap();
    for _ in 0..3 {
        let e = start_group(&cluster, &db, Some(0), None).expect_err("started beside the member before it");
        assert!(e.to_string().contains("still being shut down"), "{e}");
        // (Nor for a message of its leader's.)
        assert!(raft_for(&cluster, "P", Some(0), 1).is_err());
        std::thread::sleep(Duration::from_millis(50));
    }

    // The catalog change it waits for: it is applied, and the group starts.
    db.execute(vec![saltydb_core::Op::CreateDimension { name: "Late".into() }]).unwrap();
    wait_for(|| start_group(&cluster, &db, Some(0), None).is_ok());
    assert_eq!(db.applied_lsn(Some(0)), before + 1);
    wait_for(|| cluster.raft("P", Some(0)).is_some_and(|raft| cluster.is_leader(&raft)));
    wait_for(|| db.applied_lsn(Some(0)) > before + 1);
    assert!(cluster.raft("P", Some(0)).unwrap().metrics().borrow_watched().running_state.is_ok());
    drop(registry);
}

/// A member of a group the catalog places elsewhere is shut down for the
/// members another node has only where those came after the ones it knows
/// itself: a node that is behind answers with members from before this one
/// was taken in, and the member, the group's leader here, shut down on
/// them (the shard had just been placed back on it, and was placed
/// elsewhere again). For those it knows itself it is: it has the change in its
/// log, and was sent nothing more. (Its leader changed before it was told
/// that the change is committed: it ran on, asking the others every second.)
#[test]
fn a_member_is_not_shut_down_for_the_members_of_a_node_that_is_behind() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 2, &["a", "b"], WIRE_SECRET);
    let mine = cluster.membership().shards_of(cluster.me())[0];
    let db = registry.get("P").unwrap().clone();
    start_group(&cluster, &db, Some(mine), None).unwrap();
    let raft = cluster.raft("P", Some(mine)).unwrap();
    wait_for(|| cluster.is_leader(&raft) && db.applied_lsn(Some(mine)) == 1);
    // Its members are entry 0 of the group's log: give it later ones.
    let r = raft.clone();
    cluster.run(async move { r.add_learner(9, openraft::BasicNode::default(), false).await }).unwrap().unwrap();
    let known = raft.metrics().borrow_watched().membership_config.log_id().unwrap();
    assert!(known.index >= 2, "{known:?}");

    // Node b: its members of the group leave node a out, and are of
    // before those a knows, then the very ones.
    let behind = Arc::new(AtomicBool::new(true));
    let told = behind.clone();
    let answering = node_b_answering(move |asked| match asked {
        Msg::GroupMembers { .. } => {
            let index = if told.load(Ordering::Acquire) { 0 } else { known.index };
            Msg::MembersAt(Some((LogId { leader_id: known.leader_id, index }, vec![2, 3])))
        }
        _ => Msg::Ok,
    });
    let address = answering.peers.read().get(&2).unwrap().address.clone();
    let mut m = cluster.membership();
    m.nodes.iter_mut().find(|n| n.name == "b").unwrap().address = address;
    m.shards[mine as usize] = vec![2];
    assert!(!cluster.left_out_by_the_others("P", Some(mine)), "no member of the group but this node's");
    cluster.apply_membership(&m);
    assert!(!cluster.left_out_by_the_others("P", Some(mine)), "left out by members of before its own");
    // (The thread that retires it asks every second.)
    std::thread::sleep(Duration::from_millis(2500));
    assert!(cluster.is_leader(&raft) && cluster.raft("P", Some(mine)).is_some(), "shut down");

    behind.store(false, Ordering::Release);
    wait_for(|| cluster.raft("P", Some(mine)).is_none());
    drop(registry);
}

/// A cube given up at a node that has come to lead the cube's shard and
/// has yet to take up what the leaders before it granted is given up once
/// that is done: the ownership was taken up afterwards, from the node that
/// had granted it, and held for the rest of its lease (fifteen seconds as
/// configured), with every writer of the cube waiting for a transaction
/// that had ended. (Here the taking up is under way when the cube is given
/// up, and takes the ownership up as another node tells it.)
#[test]
fn a_cube_given_up_at_a_new_leader_is_given_up_once_it_has_taken_the_ownerships_up() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster, db) = one_node_with_a_cube(dir.path());
    let key = ("P".to_string(), 0);
    let term = cluster.raft("P", Some(0)).unwrap().metrics().borrow_watched().current_term;
    cluster.settled.lock().remove(&key);
    let one = cluster.settling.lock().entry(key.clone()).or_default().clone();
    let taking_up = one.lock();
    std::thread::scope(|s| {
        let given_up = s.spawn(|| cluster.unlock_local(&db, "K", 5).map(|_| ()));
        std::thread::sleep(Duration::from_millis(300));
        db.adopt_owners(0, &saltydb_core::ShardOwners { owned: vec![("K".to_string(), 5, 13_000)], ended: vec![] });
        cluster.settled.lock().insert(key.clone(), term);
        drop(taking_up);
        given_up.join().unwrap().unwrap();
    });
    assert_eq!(db.owners_of_shard(0), saltydb_core::ShardOwners::default());
    drop(registry);
}

/// A node that comes to lead a shard takes up what its transactions own
/// at the shard's leader, not what its own copy of the shard has owned
/// (that is held there already): a transaction that let go of its cube
/// while the other nodes were asked got it back for a lease (fifteen
/// seconds as configured), and every writer of the cube waited for a
/// transaction that had ended.
#[test]
fn a_cube_let_go_while_a_new_leader_asks_the_other_nodes_stays_let_go() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster, db) = one_node_with_a_cube(dir.path());
    let c = db.model().cube("K").unwrap().clone();
    db.own_cube(&c, 5, Duration::ZERO, None).unwrap();
    assert_eq!(db.owners_of_shard(0).owned, vec![("K".to_string(), 5, 15_000)]);
    cluster.take_up_owners(&db, 0, || {
        db.release_cube(&c, 5);
        Vec::new()
    });
    assert_eq!(db.owners_of_shard(0), saltydb_core::ShardOwners::default());
    drop(registry);
}

/// A peer connection that stalls mid-frame after the
/// first length byte is dropped within the frame read timeout instead of
/// parking a peer thread indefinitely.
#[test]
fn a_peer_stalled_mid_frame_after_first_byte_is_dropped() {
    const SECRET: &str = "a-secret-nobody-guesses-however-long";
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 1, &["a", "b"], SECRET);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let c = cluster.clone();
    let handshakes = Arc::new(std::sync::atomic::AtomicUsize::new(1));
    let peers = Arc::new(PeerSlots::default());
    let peers2 = peers.clone();
    let server = std::thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        serve(s, None, c, handshakes, peers2, Duration::from_millis(250));
    });

    let mut client = Wire::Plain(TcpStream::connect(addr).unwrap());
    client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    assert!(introduce(&mut client, &handshake_config("b", SECRET), NODE_A).is_ok());
    // Send only 1 byte of the 4-byte length prefix and stall completely.
    client.write_all(&[16u8]).unwrap();
    let started = Instant::now();
    server.join().expect("peer server thread terminated on mid-frame stall");
    assert!(started.elapsed() < Duration::from_secs(2), "stalled too long: {:?}", started.elapsed());
    assert_eq!(peers.active(), 0);
    drop(client);
    drop(registry);
}

/// A node that stops lets go of what the other nodes wait for there, as
/// its process does when it ends: a request for a cube another transaction
/// holds was waited out after the stop, for `LockWaitSeconds`.
#[test]
fn a_node_that_stops_closes_the_connections_it_serves() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster, db) = one_node_with_a_cube(dir.path());
    let cube = db.model().cube("K").unwrap().clone();
    db.own_cube(&cube, 7, Duration::ZERO, None).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (c, peers) = (cluster.clone(), Arc::new(PeerSlots::default()));
    let handshakes = Arc::new(std::sync::atomic::AtomicUsize::new(1));
    std::thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        serve(s, None, c, handshakes, peers, PEER_FRAME_TIMEOUT);
    });
    let mut asking = Wire::Plain(TcpStream::connect(addr).unwrap());
    asking.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    assert!(introduce(&mut asking, cluster.config(), NODE_A).is_ok());
    let lock =
        Msg::LockCube { db: "P".into(), cube: "K".into(), holder: 8, wait_ms: 60_000, lease_ms: 15_000, catalog: 0 };
    write_msg(&mut asking, &lock).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(cluster.served.lock().1.len(), 1);

    let stopped = Instant::now();
    cluster.stop();
    let answer = read_msg(&mut asking).map(|m| m.kind());
    assert!(answer.is_err(), "{answer:?}");
    assert!(stopped.elapsed() < Duration::from_secs(10), "let go after {:?}", stopped.elapsed());
    // (One that comes now is not served.)
    assert!(cluster.served.lock().1.is_empty());
    db.release_cube(&cube, 7);
    drop(registry);
}

/// A page of a cube's cells is given of the scan it is asked of, and one of a
/// scan another node began is not (the move asking begins its copy again); and
/// a node says how far a shard's log had come as it last changed a cube.
#[test]
fn a_page_of_a_scan_begun_at_another_node_is_not_given() {
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster, db) = one_node_with_a_cube(dir.path());
    db.write_cell("K", &["x".into(), "x".into()], 1.0).unwrap();
    let written = db.applied_lsn(Some(0));
    let ask = |msg: Msg| serve::answer(&cluster, msg, cluster.me()).unwrap();
    let page = |scan: u64, start: u64| ask(Msg::CubeCells { db: "P".into(), cube: "K".into(), scan, start, limit: 1 });
    assert!(matches!(page(5, 1), Msg::Applied(false)));
    assert!(matches!(page(5, 0), Msg::CellPage(cells) if cells.len() == 1));
    assert!(matches!(page(6, 1), Msg::Applied(false)));
    assert!(matches!(page(5, 1), Msg::CellPage(cells) if cells.is_empty()));
    db.execute(vec![Op::CreateCube { name: "L".into(), dimensions: vec!["D".into(), "M".into()] }]).unwrap();
    db.write_cell("L", &["x".into(), "x".into()], 1.0).unwrap();
    let of = |cube: &str| ask(Msg::CubeWritten { db: "P".into(), cube: cube.into(), shard: 0, at: written });
    assert!(matches!(of("K"), Msg::Count(at) if at == written), "{:?}", of("K"));
    assert!(matches!(of("L"), Msg::Count(at) if at > written), "{:?}", of("L"));
    drop(registry);
}

/// At most `MAX_PEER_CONNECTIONS` peer connections are served at once:
/// the next is refused (and counted) until one ends, and a burst of
/// refusals is one warning in `PEER_REFUSALS_WARN_EVERY`.
#[test]
fn peer_connections_past_the_cap_are_refused_and_warned_of_once_a_burst() {
    let slots = Arc::new(PeerSlots::default());
    let t0 = Instant::now();
    let held: Vec<_> = (0..MAX_PEER_CONNECTIONS).map(|_| slots.take(t0).expect("a slot under the cap")).collect();
    assert_eq!(slots.active(), MAX_PEER_CONNECTIONS);
    assert!(slots.take(t0).is_none(), "connection {} is refused", MAX_PEER_CONNECTIONS + 1);
    assert_eq!(slots.active(), MAX_PEER_CONNECTIONS, "a refusal holds no slot");
    // (The refusal just made warned: those after it, within the time, do not.)
    assert!(!slots.refuse(t0 + Duration::from_secs(1)));
    assert!(!slots.refuse(t0 + PEER_REFUSALS_WARN_EVERY - Duration::from_millis(1)));
    assert!(slots.refuse(t0 + PEER_REFUSALS_WARN_EVERY), "warned again once the time has passed");
    drop(held);
    assert_eq!(slots.active(), 0, "slots are given back as connections end");
    assert!(slots.take(t0).is_some());
}

/// A peer that shows the secret while `MAX_PEER_CONNECTIONS` others are
/// being served is let go at once, not served (its thread ends).
#[test]
fn the_peer_connection_past_the_cap_is_let_go_after_its_handshake() {
    const SECRET: &str = "a-secret-nobody-guesses-however-long";
    let dir = tempfile::tempdir().unwrap();
    let (registry, cluster) = registry(dir.path(), 1, &["a", "b"], SECRET);
    let slots = Arc::new(PeerSlots::default());
    let held: Vec<_> = (0..MAX_PEER_CONNECTIONS).map(|_| slots.take(Instant::now()).unwrap()).collect();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (c, served) = (cluster.clone(), slots.clone());
    let (done, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        let handshakes = Arc::new(std::sync::atomic::AtomicUsize::new(1));
        serve(s, None, c, handshakes, served, Duration::from_secs(30));
        let _ = done.send(());
    });
    let mut client = Wire::Plain(TcpStream::connect(addr).unwrap());
    client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    assert!(introduce(&mut client, &handshake_config("b", SECRET), NODE_A).is_ok(), "the secret is accepted");
    assert!(ended.recv_timeout(Duration::from_secs(5)).is_ok(), "connection 513 was served");
    assert_eq!(slots.active(), MAX_PEER_CONNECTIONS);
    let mut byte = [0u8; 1];
    assert!(matches!(client.read(&mut byte), Ok(0) | Err(_)), "the connection is closed");
    drop(held);
    drop(client);
    drop(registry);
}

/// What a handshake costs (printed with `SALTYDB_WIRE_SIZES` set): the
/// bytes each side sends and the time of one over the loopback.
#[test]
fn what_a_handshake_costs() {
    if std::env::var_os("SALTYDB_WIRE_SIZES").is_none() {
        return;
    }
    const SECRET: &str = "a-secret-nobody-guesses-however-long";
    const ROUNDS: usize = 2_000;
    let reached = Cluster::new(handshake_config("a", SECRET));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let t = std::thread::spawn(move || {
        for _ in 0..ROUNDS * 3 {
            let (s, _) = listener.accept().unwrap();
            s.set_nodelay(true).unwrap();
            let mut s = Wire::Plain(s);
            assert!(admit(&mut s, &reached, Instant::now() + HANDSHAKE_DEADLINE).is_some());
        }
    });
    let config = handshake_config("b", SECRET);
    let mut best = Duration::MAX;
    for _ in 0..3 {
        let started = Instant::now();
        for _ in 0..ROUNDS {
            let s = TcpStream::connect(addr).unwrap();
            s.set_nodelay(true).unwrap();
            let mut s = Wire::Plain(s);
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            assert!(introduce(&mut s, &config, NODE_A).is_ok());
        }
        best = best.min(started.elapsed());
    }
    t.join().unwrap();
    println!(
        "a handshake over the loopback, connection included: {:?} (best of 3 runs of {ROUNDS})",
        best / ROUNDS as u32
    );
}

/// What a test's subscriber writes (the event log's lines).
#[derive(Clone, Default)]
struct Logged(Arc<Mutex<Vec<u8>>>);

impl Write for Logged {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Logged {
    type Writer = Logged;
    fn make_writer(&'a self) -> Logged {
        self.clone()
    }
}

/// Runs `what` and returns what it logged on this thread with its answer.
pub(super) fn logged<T>(what: impl FnOnce() -> T) -> (T, String) {
    let written = Logged::default();
    let subscriber = tracing_subscriber::fmt().with_writer(written.clone()).with_ansi(false).finish();
    // (A second subscriber beside this one while it listens. With one
    // alone, a line whose place in the code is first reached on the thread
    // of another test, which has none, is noted as of interest to nobody,
    // and this thread never gets it: tests run beside each other lost
    // lines that way, three runs of four once two more tests ran here.)
    let _beside = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let answer = tracing::subscriber::with_default(subscriber, what);
    let text = String::from_utf8(written.0.lock().clone()).unwrap();
    (answer, text)
}

/// One handshake between a node reached that speaks `reached` and a node
/// connecting that speaks `connecting`: whether the first admitted the
/// second, what the first logged, and what the second got.
fn handshake_between(reached: u32, connecting: u32) -> (bool, String, std::result::Result<(), Introduced>) {
    const SECRET: &str = "a-secret-nobody-guesses-however-long";
    let cluster = Cluster::new(handshake_config("a", SECRET));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let client = std::thread::spawn(move || {
        let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        introduce_as(&mut s, &handshake_config("b", SECRET), NODE_A, connecting, &Side::default()).map(drop)
    });
    let (admitted, log) = logged(|| {
        let (s, _) = listener.accept().unwrap();
        admit_as(&mut Wire::Plain(s), &cluster, Instant::now() + HANDSHAKE_DEADLINE, reached).is_some()
    });
    (admitted, log, client.join().unwrap())
}

/// The first eight bytes of a connection between nodes are the same in
/// every release: a mark and the version. The mark read as a frame's
/// length (as a release from before the version reads it) is past any
/// frame, and a frame's length is no mark.
#[test]
fn the_opening_of_a_connection_is_a_mark_and_the_version() {
    assert_eq!(opening(1), *b"SDBW\x01\0\0\0");
    assert_eq!(opening(0x0102_0304), *b"SDBW\x04\x03\x02\x01");
    for v in [0, 1, 2, WIRE_VERSION, u32::MAX - 1, u32::MAX] {
        assert_eq!(version_of(&opening(v)), Some(v));
    }
    assert!(u32::from_le_bytes(*b"SDBW") as usize > MAX_FRAME, "an earlier release refuses it as a frame");
    let mut frame = Vec::new();
    write_frame(&mut frame, &Hello::Greet { node: "b".into(), nonce: vec![0; 32] }, usize::MAX).unwrap();
    assert_eq!(version_of(frame[..8].try_into().unwrap()), None, "a frame is no opening");
    assert_eq!(version_of(b"sDBW\x01\0\0\0"), None);
    // (Every byte of the mark counts.)
    for byte in 0..4 {
        for bit in 0..8 {
            let mut other = opening(1);
            other[byte] ^= 1 << bit;
            assert!(!marked(&other) && version_of(&other).is_none(), "byte {byte} bit {bit}");
        }
    }
    assert_eq!(version_of(b"SDBX\x01\0\0\0"), None);
    assert_eq!(version_of(&[0; 8]), None);
}

/// Nodes of one wire version connect; a node of a lower or a higher one
/// is refused, whichever of the two connects, and both are told the two
/// versions: the node connecting by its error, the node reached by its
/// event log.
#[test]
fn nodes_of_another_wire_version_are_refused_both_ways() {
    for version in [WIRE_VERSION, 7, 8, 0, u32::MAX] {
        let (admitted, log, introduced) = handshake_between(version, version);
        assert!(admitted && introduced.is_ok(), "version {version} on both nodes");
        assert!(!log.contains("wire version"), "{log}");
    }
    // (Reached, connecting): the connecting node lower, then higher.
    for (reached, connecting) in [(8, 7), (7, 8), (WIRE_VERSION + 1, WIRE_VERSION), (WIRE_VERSION, WIRE_VERSION + 1)] {
        let (admitted, log, introduced) = handshake_between(reached, connecting);
        assert!(!admitted, "{connecting} reached {reached}");
        // The node connecting learns the version of the node it reached.
        assert!(matches!(introduced, Err(Introduced::Version(v)) if v == reached), "{connecting} reached {reached}");
        // The node reached says both, and what to do, once.
        let lines: Vec<&str> = log.lines().filter(|l| l.contains("wire version")).collect();
        assert_eq!(lines.len(), 1, "{log}");
        let said = format!("speaks wire version {connecting} and this node speaks wire version {reached}");
        assert!(lines[0].contains("WARN") && lines[0].contains(&said), "{log}");
        assert!(lines[0].contains("a node connecting from 127.0.0.1:"), "{log}");
        assert!(lines[0].contains("Run the same release on every node"), "{log}");
    }
}

/// A node of a release from before the wire version (its first bytes are
/// a frame) is refused by the node it reaches, which says so in its event
/// log; and a node that reaches such a one (it reads the mark as a frame
/// too large and closes) or something that is no node at all says which
/// version it speaks itself.
#[test]
fn a_node_that_tells_no_wire_version_is_refused() {
    const SECRET: &str = "a-secret-nobody-guesses-however-long";
    // Reaching this node.
    let cluster = Cluster::new(handshake_config("a", SECRET));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let old = std::thread::spawn(move || {
        let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write_hello(&mut s, &Hello::Greet { node: "b".into(), nonce: vec![1; 32] }).unwrap();
        let mut answer = Vec::new();
        let _ = s.read_to_end(&mut answer);
        answer
    });
    let (admitted, log) = logged(|| {
        let (s, _) = listener.accept().unwrap();
        admit(&mut Wire::Plain(s), &cluster, Instant::now() + HANDSHAKE_DEADLINE).is_some()
    });
    assert!(!admitted);
    assert!(old.join().unwrap().is_empty(), "nothing is sent to it");
    let said = format!("did not begin with a wire version (this node speaks wire version {WIRE_VERSION})");
    assert!(log.contains("WARN") && log.contains(&said), "{log}");

    // Reached by this node: one that closes on the mark, as a release
    // from before it does.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let old = std::thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        let mut s = Wire::Plain(s);
        let mut len = [0u8; 4];
        s.read_exact(&mut len).unwrap();
        assert!(read_body(&mut s, len, MAX_HELLO, timed_out).is_err());
        // (What it was sent besides is read before it closes, so that
        // the close is seen as one on every system.)
        drain(&mut s, Instant::now() + Duration::from_secs(1));
    });
    let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let Err(Introduced::Silent(e)) = introduce(&mut s, &handshake_config("b", SECRET), NODE_A) else {
        panic!("a node that tells no version was taken for one of this release")
    };
    old.join().unwrap();
    let said =
        format!("closed the connection before it told its wire version (this node speaks wire version {WIRE_VERSION})");
    assert!(e.to_string().contains(&said) && e.to_string().contains("same release"), "{e}");

    // And something that answers with other bytes.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let other = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        s.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").unwrap();
        drain(&mut Wire::Plain(s), Instant::now() + Duration::from_secs(1));
    });
    let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let Err(Introduced::Refused(e)) = introduce(&mut s, &handshake_config("b", SECRET), NODE_A) else {
        panic!("an answer that is no opening was taken for one")
    };
    other.join().unwrap();
    assert!(e.to_string().contains("did not begin with a wire version"), "{e}");
}

/// A node that told another wire version is not asked again at once:
/// every request for it fails with the message of the refusal and opens
/// no connection until `WIRE_RETRY` has passed, the event log is told
/// once in `WIRE_WARN_EVERY`, and the node is asked again as soon as it
/// reaches this one speaking its version.
#[test]
fn a_node_refused_for_its_wire_version_is_left_alone_for_a_while() {
    const SECRET: &str = "a-secret-nobody-guesses-however-long";
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let config = move |node: &str| {
        crate::config::Config::from_json(&format!(
            r#"{{"Cluster":{{"NodeId":"{node}","CatalogNode":"a","Secret":"{SECRET}","Nodes":[{{"Id":"a","Address":"127.0.0.1:1"}},{{"Id":"b","Address":"{addr}"}}]}},
                "Databases":[{{"Name":"P","Storage":{{"DataDirectory":"x"}}}}]}}"#
        ))
        .unwrap()
        .cluster
        .unwrap()
    };
    // Node b speaks the next version; later, this node's.
    let b = Cluster::new(config("b"));
    let (connections, upgraded) = (Arc::new(std::sync::atomic::AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
    let (seen, same) = (connections.clone(), upgraded.clone());
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let Ok(s) = s else { return };
            seen.fetch_add(1, Ordering::AcqRel);
            let version = if same.load(Ordering::Acquire) { WIRE_VERSION } else { WIRE_VERSION + 1 };
            admit_as(&mut Wire::Plain(s), &b, Instant::now() + HANDSHAKE_DEADLINE, version);
        }
    });
    let a = Cluster::new(config("a"));
    let peer = a.peers.read().get(&2).cloned().unwrap();
    let said = format!(
        "node b ({addr}) speaks wire version {} and this node speaks wire version {WIRE_VERSION}: nodes of different releases do not talk to each other. Run the same release on every node (a cluster is upgraded all at once).",
        WIRE_VERSION + 1
    );
    let started = Instant::now();
    let (errors, log) = logged(|| {
        (0..500).map(|_| a.call(2, &Msg::Ok, true, Wait::For(Duration::from_secs(5))).unwrap_err()).collect::<Vec<_>>()
    });
    assert!(started.elapsed() < WIRE_RETRY, "the requests took {:?}", started.elapsed());
    for e in &errors {
        assert!(matches!(e, Error::Cluster { sent: false, .. }) && e.to_string().contains(&said), "{e}");
    }
    assert_eq!(connections.load(Ordering::Acquire), 1, "one connection for 500 requests");
    let lines: Vec<&str> = log.lines().filter(|l| l.contains("wire version")).collect();
    assert_eq!(lines.len(), 1, "{log}");
    assert!(lines[0].contains("WARN") && lines[0].contains(&said), "{log}");
    assert!(peer.pool.lock().is_empty());

    // The refusal stands for `WIRE_RETRY`, and a later one is logged
    // again only after `WIRE_WARN_EVERY`.
    let refused = Refused::default();
    let t0 = Instant::now();
    assert!(refused.held(t0).is_none());
    let (_, log) = logged(|| refused.refuse(t0, "b", "10.0.0.2:7101", 3, 2));
    assert_eq!(log.matches("speaks wire version 3 and this node speaks wire version 2").count(), 1, "{log}");
    assert!(refused.held(t0).is_some() && refused.held(t0 + WIRE_RETRY - Duration::from_millis(1)).is_some());
    assert!(refused.held(t0 + WIRE_RETRY).is_none(), "tried again after WIRE_RETRY");
    let (_, log) = logged(|| {
        let mut at = t0;
        while at + WIRE_RETRY < t0 + WIRE_WARN_EVERY {
            at += WIRE_RETRY;
            refused.refuse(at, "b", "10.0.0.2:7101", 3, 2);
        }
    });
    assert!(log.is_empty(), "refused again within WIRE_WARN_EVERY: {log}");
    let (_, log) = logged(|| refused.refuse(t0 + WIRE_WARN_EVERY, "b", "10.0.0.2:7101", 3, 2));
    assert_eq!(log.matches("wire version 3").count(), 1, "{log}");
    assert!(refused.held(t0 + WIRE_WARN_EVERY + WIRE_RETRY - Duration::from_millis(1)).is_some());
    refused.clear();
    assert!(refused.held(t0 + WIRE_WARN_EVERY).is_none());

    // The node reached counts the same way: one line in WIRE_WARN_EVERY.
    let turned = Turned::default();
    assert!(turned.away(t0, "10.0.0.2:50000", Some(3), 2));
    assert!(!turned.away(t0 + Duration::from_secs(1), "10.0.0.2:50001", Some(3), 2));
    assert!(!turned.away(t0 + WIRE_WARN_EVERY - Duration::from_millis(1), "10.0.0.2:50002", Some(4), 2));
    let (told, log) = logged(|| turned.away(t0 + WIRE_WARN_EVERY, "10.0.0.2:50003", Some(3), 2));
    assert!(told && log.contains("refused=3"), "{log}");

    // Node b, upgraded, reaches this node: it is asked again at once.
    assert!(peer.wire.held(Instant::now()).is_some(), "still refused");
    upgraded.store(true, Ordering::Release);
    let reaching = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = reaching.local_addr().unwrap();
    let from_b = std::thread::spawn(move || {
        let mut s = Wire::Plain(TcpStream::connect(at).unwrap());
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        introduce(&mut s, &config("b"), NODE_A).is_ok()
    });
    let (s, _) = reaching.accept().unwrap();
    assert!(admit(&mut Wire::Plain(s), &a, Instant::now() + HANDSHAKE_DEADLINE).is_some());
    assert!(from_b.join().unwrap());
    assert!(peer.wire.held(Instant::now()).is_none());
    assert!(a.connect(&peer).is_ok(), "node b is reached");
    assert_eq!(connections.load(Ordering::Acquire), 2);
}

pub(super) const WIRE_SECRET: &str = "a-secret-nobody-guesses-however-long";

/// Node a, as the lists of these tests have it.
pub(super) const NODE_A: Numbered = Numbered { cluster: 1, number: 1 };

/// The configuration of node `node` of two, where node b listens at `b`.
fn one_of_two(node: &str, b: std::net::SocketAddr) -> ClusterConfig {
    crate::config::Config::from_json(&format!(
        r#"{{"Cluster":{{"NodeId":"{node}","CatalogNode":"a","Secret":"{WIRE_SECRET}","Nodes":[{{"Id":"a","Address":"127.0.0.1:1"}},{{"Id":"b","Address":"{b}"}}]}},
                "Databases":[{{"Name":"P","Storage":{{"DataDirectory":"x"}}}}]}}"#
    ))
    .unwrap()
    .cluster
    .unwrap()
}

/// What stands for node b: a listener, the wire version it speaks (as
/// it is changed) and the connections that reached it. Each connection
/// has a thread of its own, as on a node, and is first handed to
/// `before` (what a test holds it up with).
struct NodeB {
    addr: std::net::SocketAddr,
    version: Arc<std::sync::atomic::AtomicU32>,
    connections: Arc<std::sync::atomic::AtomicUsize>,
    /// It closes what reaches it without a word (a node with no room).
    closes: Arc<AtomicBool>,
    /// It listens no more.
    gone: Arc<AtomicBool>,
}

impl NodeB {
    fn listening(version: u32, before: impl Fn() + Send + Sync + 'static) -> NodeB {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let b = Cluster::new(one_of_two("b", addr));
        let version = Arc::new(std::sync::atomic::AtomicU32::new(version));
        let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (speaks, seen, before) = (version.clone(), connections.clone(), Arc::new(before));
        let (closes, gone) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (closing, going) = (closes.clone(), gone.clone());
        std::thread::spawn(move || {
            for s in listener.incoming() {
                let Ok(s) = s else { return };
                if going.load(Ordering::Acquire) {
                    return;
                }
                seen.fetch_add(1, Ordering::AcqRel);
                let (b, speaks, before, closing) = (b.clone(), speaks.clone(), before.clone(), closing.clone());
                std::thread::spawn(move || {
                    before();
                    let mut s = Wire::Plain(s);
                    if closing.load(Ordering::Acquire) {
                        // (What it was sent is read first, so that the
                        // close is seen as one on every system.)
                        return drain(&mut s, Instant::now() + Duration::from_millis(50));
                    }
                    let version = speaks.load(Ordering::Acquire);
                    admit_as(&mut s, &b, Instant::now() + HANDSHAKE_DEADLINE, version);
                });
            }
        });
        NodeB { addr, version, connections, closes, gone }
    }

    /// Stops listening: connections to its address are refused.
    fn stop(&self) {
        self.gone.store(true, Ordering::Release);
        drop(TcpStream::connect(self.addr));
        while TcpStream::connect_timeout(&self.addr, Duration::from_millis(200)).is_ok() {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn reached(&self) -> usize {
        self.connections.load(Ordering::Acquire)
    }
}

/// `n` requests for node b made at once by node `a`: what each got.
fn at_once(a: &Arc<Cluster>, n: usize) -> Vec<Result<Msg>> {
    let together = Arc::new(std::sync::Barrier::new(n));
    let asking: Vec<_> = (0..n)
        .map(|_| {
            let (a, together) = (a.clone(), together.clone());
            std::thread::spawn(move || {
                together.wait();
                a.call(2, &Msg::Ok, true, Wait::For(Duration::from_secs(5)))
            })
        })
        .collect();
    asking.into_iter().map(|t| t.join().unwrap()).collect()
}

/// `n` connections to node b opened at once by node `a`: how each went.
fn connected_at_once(a: &Arc<Cluster>, n: usize) -> Vec<Result<()>> {
    let together = Arc::new(std::sync::Barrier::new(n));
    let asking: Vec<_> = (0..n)
        .map(|_| {
            let (a, together) = (a.clone(), together.clone());
            std::thread::spawn(move || {
                let peer = a.peers.read().get(&2).cloned().unwrap();
                together.wait();
                a.connect(&peer).map(|_| ())
            })
        })
        .collect();
    asking.into_iter().map(|t| t.join().unwrap()).collect()
}

/// The node reached keeps the line about nodes of another wire version
/// apart from the line about connections that told none: whatever else
/// knocks on the cluster's port (a scanner, a health check, a node of a
/// release from before the version), a node of another version is named
/// in the event log with both versions.
#[test]
fn a_connection_that_tells_no_version_does_not_take_the_line_of_a_node_of_another() {
    let cluster = Cluster::new(handshake_config("a", WIRE_SECRET));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let knock = move || {
        let knocking = std::thread::spawn(move || {
            let mut s = TcpStream::connect(addr).unwrap();
            s.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
            let _ = s.read_to_end(&mut Vec::new());
        });
        let (s, _) = listener.accept().unwrap();
        assert!(admit(&mut Wire::Plain(s), &cluster, Instant::now() + HANDSHAKE_DEADLINE).is_none());
        knocking.join().unwrap();
        let other = std::thread::spawn(move || {
            let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            introduce_as(&mut s, &handshake_config("b", WIRE_SECRET), NODE_A, WIRE_VERSION + 1, &Side::default())
        });
        let (s, _) = listener.accept().unwrap();
        assert!(admit(&mut Wire::Plain(s), &cluster, Instant::now() + HANDSHAKE_DEADLINE).is_none());
        assert!(matches!(other.join().unwrap(), Err(Introduced::Version(WIRE_VERSION))));
    };
    // Something that is no node first, then a node of the next version,
    // ten times over.
    let (_, log) = logged(|| (0..10).for_each(|_| knock()));
    let none = "did not begin with a wire version";
    let both = format!("speaks wire version {} and this node speaks wire version {WIRE_VERSION}", WIRE_VERSION + 1);
    assert_eq!(log.lines().filter(|l| l.contains(none)).count(), 1, "{log}");
    assert_eq!(log.lines().filter(|l| l.contains(&both)).count(), 1, "{log}");
    assert_eq!(log.lines().count(), 2, "{log}");

    // An hour of it: something without a version every second, a node of
    // another version every five. A line a minute for each, and each
    // counts its own.
    let (turned, t0) = (Turned::default(), Instant::now());
    let (_, log) = logged(|| {
        for second in 0..3600u64 {
            let at = t0 + Duration::from_secs(second);
            turned.away(at, "10.0.0.9:40000", None, 2);
            if second % 5 == 0 {
                turned.away(at, "10.0.0.2:50000", Some(3), 2);
            }
        }
    });
    let lines = |what: &str| log.lines().filter(|l| l.contains(what)).map(str::to_string).collect::<Vec<_>>();
    let (none, both) = (lines(none), lines("speaks wire version 3 and this node speaks wire version 2"));
    assert_eq!((none.len(), both.len()), (60, 60), "{log}");
    assert!(none[0].ends_with("refused=1") && both[0].ends_with("refused=1"), "{log}");
    assert!(none[1..].iter().all(|l| l.ends_with("refused=60")), "{log}");
    assert!(both[1..].iter().all(|l| l.ends_with("refused=12")), "{log}");
}

/// Requests made at once for a node whose wire version is not known yet
/// open one connection between them: the first finds out and the others
/// wait for it, so a node of another version is reached once (it was
/// once for every request under way), again each time the refusal
/// lapses.
#[test]
fn requests_at_once_for_a_node_of_another_wire_version_open_one_connection() {
    let b = NodeB::listening(WIRE_VERSION + 1, || {});
    let a = Cluster::new(one_of_two("a", b.addr));
    let peer = a.peers.read().get(&2).cloned().unwrap();
    let said = format!(
        "node b ({}) speaks wire version {} and this node speaks wire version {WIRE_VERSION}",
        b.addr,
        WIRE_VERSION + 1
    );
    for round in 1..=3 {
        for answer in at_once(&a, 64) {
            let e = answer.unwrap_err();
            assert!(matches!(e, Error::Cluster { sent: false, .. }) && e.to_string().contains(&said), "{e}");
        }
        assert_eq!(b.reached(), round, "one connection for the 64 requests of round {round}");
        peer.wire.lapse();
    }
}

/// A refused connection is read for a moment before it is closed, so
/// that the version just told arrives: closed with the connecting
/// node's greeting unread, the eight bytes were lost on their way some
/// of the time, and the node connecting took the other for one that is
/// down.
#[test]
fn a_node_of_another_wire_version_is_told_the_version_every_time() {
    let cluster = Cluster::new(handshake_config("a", WIRE_SECRET));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    const TIMES: usize = 300;
    let reached = std::thread::spawn(move || {
        for _ in 0..=TIMES {
            let (s, _) = listener.accept().unwrap();
            assert!(admit_as(&mut Wire::Plain(s), &cluster, Instant::now() + HANDSHAKE_DEADLINE, WIRE_VERSION + 1)
                .is_none());
        }
    });
    // The greeting has arrived, unread, well before the answer is read.
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut sent = opening(WIRE_VERSION).to_vec();
    write_frame(&mut sent, &Hello::Greet { node: "b".into(), nonce: vec![1; 32] }, usize::MAX).unwrap();
    s.write_all(&sent).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let mut told = [0u8; 8];
    s.read_exact(&mut told).expect("the version told was lost");
    assert_eq!(told, opening(WIRE_VERSION + 1));
    drop(s);
    // And as nodes connect.
    let config = handshake_config("b", WIRE_SECRET);
    for i in 0..TIMES {
        let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        match introduce(&mut s, &config, NODE_A) {
            Err(Introduced::Version(v)) => assert_eq!(v, WIRE_VERSION + 1),
            Err(Introduced::Silent(e) | Introduced::Refused(e)) => panic!("handshake {i}: {e}"),
            Ok(()) => panic!("handshake {i}: admitted"),
        }
    }
    reached.join().unwrap();
}

/// A node that was refused, then reached speaking this node's version,
/// then refused again is in the event log both times: reaching it clears
/// what was noted of the refusal.
#[test]
fn a_node_refused_again_after_it_was_reached_is_logged_again() {
    let b = NodeB::listening(WIRE_VERSION + 1, || {});
    let a = Cluster::new(one_of_two("a", b.addr));
    let peer = a.peers.read().get(&2).cloned().unwrap();
    let said = format!("node b ({}) speaks wire version {}", b.addr, WIRE_VERSION + 1);
    let refused = || logged(|| a.connect(&peer).map(|_| ()).unwrap_err().to_string());
    let (e, log) = refused();
    assert!(e.contains(&said) && log.matches(&said).count() == 1, "{e}\n{log}");
    // (Refused again within the minute: not a second line.)
    peer.wire.lapse();
    let (e, log) = refused();
    assert!(e.contains(&said) && log.is_empty(), "{e}\n{log}");
    peer.wire.lapse();
    b.version.store(WIRE_VERSION, Ordering::Release);
    assert!(a.connect(&peer).is_ok());
    b.version.store(WIRE_VERSION + 1, Ordering::Release);
    let (e, log) = refused();
    assert!(e.contains(&said) && log.matches(&said).count() == 1, "{e}\n{log}");
    assert_eq!(b.reached(), 4);
}

/// A node that closes the connection before its eight bytes, or sends
/// none in time, is not said to speak another version: one that is
/// silent is busy or frozen (a release from before the version closes
/// at once), and one that closes may be restarting or full as well.
#[test]
fn a_node_that_closes_or_is_silent_is_not_said_to_run_another_release() {
    let config = handshake_config("b", WIRE_SECRET);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    // Closed as it arrives (a node with no room for the connection).
    let full = std::thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        drain(&mut Wire::Plain(s), Instant::now() + Duration::from_millis(50));
        listener
    });
    let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let Err(Introduced::Silent(e)) = introduce(&mut s, &config, NODE_A) else {
        panic!("a connection closed was taken for a node")
    };
    let e = e.to_string();
    let closed = format!(
        "the node closed the connection before it told its wire version (this node speaks wire version {WIRE_VERSION}): it is restarting or has no room for another connection, or it runs a release from before nodes told theirs (in that case run the same release on every node)"
    );
    assert!(e.contains(&closed), "{e}");
    // Silent.
    let listener = full.join().unwrap();
    let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
    let _held = listener.accept().unwrap();
    s.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    let Err(Introduced::Silent(e)) = introduce(&mut s, &config, NODE_A) else {
        panic!("a silent connection was taken for a node")
    };
    let e = e.to_string();
    assert!(e.contains("the node accepted the connection and did not answer in time (it is busy or frozen)"), "{e}");
    assert!(!e.contains("release") && !e.contains("wire version"), "{e}");
}

/// Only the first connection to a node finds its wire version out with
/// the others waiting: a node known to speak this node's version is
/// connected to by as many requests at once as there are, as before.
#[test]
fn a_node_of_this_wire_version_is_connected_to_by_many_at_once() {
    // (Node b answers no connection before four are open at once.)
    let (gate, four) = (Arc::new(AtomicBool::new(false)), Arc::new(std::sync::Barrier::new(4)));
    let (gated, all) = (gate.clone(), four.clone());
    let b = NodeB::listening(WIRE_VERSION, move || {
        if gated.load(Ordering::Acquire) {
            all.wait();
        }
    });
    let a = Cluster::new(one_of_two("a", b.addr));
    let peer = a.peers.read().get(&2).cloned().unwrap();
    // Not known yet: the requests made at once all connect, the first
    // before the others.
    assert!(!peer.wire.open());
    for made in connected_at_once(&a, 8) {
        made.unwrap();
    }
    assert!(peer.wire.open() && peer.wire.turn().unwrap().is_none());
    assert_eq!(b.reached(), 8);
    // Known: four at once (one after another, none would be answered).
    gate.store(true, Ordering::Release);
    for made in connected_at_once(&a, 4) {
        made.unwrap();
    }
    assert_eq!(b.reached(), 12);
}

/// The requests that waited for the first connection to a node get what
/// it got when it failed without a version told (they do not each try
/// in turn), and a node that could not be reached is found out about
/// again by one request: what comes back at its address may be another
/// release.
#[test]
fn a_node_that_could_not_be_reached_is_asked_its_wire_version_again_by_one() {
    let b = NodeB::listening(WIRE_VERSION, || std::thread::sleep(Duration::from_millis(300)));
    let a = Cluster::new(one_of_two("a", b.addr));
    let peer = a.peers.read().get(&2).cloned().unwrap();
    // It closes what reaches it, 300 ms later: one connection for eight
    // requests, and one error.
    b.closes.store(true, Ordering::Release);
    for made in connected_at_once(&a, 8) {
        let e = made.unwrap_err().to_string();
        assert!(e.contains("closed the connection before it told its wire version"), "{e}");
    }
    assert_eq!(b.reached(), 1);
    // A later request tries for itself.
    assert!(a.connect(&peer).is_err());
    assert_eq!(b.reached(), 2);
    // Reached, it is known; closing on this node after that, it is not.
    b.closes.store(false, Ordering::Release);
    assert!(a.connect(&peer).is_ok() && peer.wire.open());
    b.closes.store(true, Ordering::Release);
    assert!(a.connect(&peer).is_err());
    assert!(!peer.wire.open() && peer.wire.turn().unwrap().is_some());
    // Nor when nothing listens at its address.
    b.closes.store(false, Ordering::Release);
    assert!(a.connect(&peer).is_ok() && peer.wire.open());
    b.stop();
    let e = a.connect(&peer).map(|_| ()).unwrap_err().to_string();
    assert!(e.contains("unreachable"), "{e}");
    assert!(!peer.wire.open() && peer.wire.turn().unwrap().is_some());
    // (A refusal noted is kept through it.)
    let refused = Refused::default();
    refused.refuse(Instant::now(), "b", "10.0.0.2:7101", 3, 2);
    refused.forget();
    assert!(refused.held(Instant::now()).is_some());
}

/// What answers at an address and tells this wire version, then answers
/// the greeting with `reply` (a frame as it is) and waits to be closed.
fn answering(reply: Vec<u8>) -> std::result::Result<(), Introduced> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let it = std::thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        let mut s = Wire::Plain(s);
        let mut told = [0u8; 8];
        s.read_exact(&mut told).unwrap();
        s.write_all(&opening(WIRE_VERSION)).unwrap();
        assert_eq!(read_hello(&mut s).unwrap().unwrap().kind(), "Greet");
        let _ = s.write_all(&reply);
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let _ = s.read_to_end(&mut Vec::new());
    });
    let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let introduced = introduce(&mut s, &handshake_config("b", "a-secret-nobody-guesses-however-long"), NODE_A);
    drop(s);
    it.join().unwrap();
    introduced
}

/// Before both nodes have shown the secret a connection carries the
/// messages of the handshake and no other, on both ends: a frame longer
/// than any of them is refused by its length, with none of it read, and
/// a message of cells is refused as its name is read. (Both ends read
/// any message: 64 KiB of empty cells were 6 MB of room on the node
/// reached, and the node connecting read a frame of up to a gigabyte and
/// put the whole message into its error, 800 MB for 4 MB.)
#[test]
fn a_handshake_reads_its_own_messages_and_no_other() {
    // The handshake's messages are read as they are written.
    let hello = |msg: &Msg| ciborium::from_reader::<Hello, _>(&framed(msg)[4..]);
    let msg = Msg::Error(Error::Config("refused".into()));
    let read = hello(&msg).unwrap_or_else(|e| panic!("{}: {e}", msg.kind()));
    assert_eq!(framed(&read), framed(&msg), "{}", msg.kind());
    assert_eq!(read.kind(), msg.kind());
    let told = Hello::Ok { mac: vec![1; 32], side: vec![2; 9] };
    let read: Hello = ciborium::from_reader(&framed(&told)[4..]).unwrap();
    assert_eq!((framed(&read), read.kind()), (framed(&told), "Ok"));
    // No other message is.
    let empty = Msg::CellsAt { cells: vec![CellValue::Number(0.0); 200_000], positions: Vec::new() };
    let cells = framed(&empty);
    assert!(cells.len() < MAX_HELLO, "{} bytes of 200,000 empty cells", cells.len());
    for msg in [
        empty,
        // (A connection is made with word of the node itself, and no less.)
        Msg::Ok,
        Msg::CellPage(Vec::new()),
        Msg::Count(3),
        Msg::CubeCount { db: "D".into(), cube: "C".into() },
        Msg::NotLeader { leader: None },
        Msg::ReadCells { db: "D".into(), cube: "C".into(), coords: Places::one(&[0]), sandbox: None, catalog: 0 },
    ] {
        assert!(hello(&msg).is_err(), "{} read in a handshake", msg.kind());
    }
    // Nor any error but the one a handshake is refused with: one that
    // names a kind of object has the kind's text kept for as long as the
    // process runs, and is read of no node that has not shown the secret.
    for e in [
        Error::NotFound { kind: "Cube", name: "C".into() },
        Error::AlreadyExists { kind: "Dimension", name: "D".into() },
        Error::InvalidName { kind: "Element", name: "E".into() },
        Error::invalid("refused"),
        Error::Cluster { sent: true, message: "refused".into() },
    ] {
        let said = e.to_string();
        assert!(hello(&Msg::Error(e)).is_err(), "{said} read in a handshake");
    }

    // The node connecting: what answers with cells is refused, and is
    // told of in a line, not with its cells.
    let refused = |reply: Vec<u8>| match answering(reply) {
        Err(Introduced::Refused(e)) => e.to_string(),
        Err(Introduced::Silent(e)) => panic!("taken to be down: {e}"),
        Err(Introduced::Version(v)) => panic!("version {v}"),
        Ok(()) => panic!("introduced"),
    };
    let e = refused(cells.clone());
    assert!(e.contains("no message of a handshake") && e.len() < 300, "{e}");
    // A frame said to be longer than a handshake's: refused by what it
    // says, although nothing of it follows (it was waited for and read).
    let mut long = ((MAX_HELLO + 1) as u32).to_le_bytes().to_vec();
    long.extend_from_slice(&cells[4..40]);
    let started = Instant::now();
    let e = refused(long);
    assert!(e.contains("frame too large"), "{e}");
    assert!(started.elapsed() < Duration::from_secs(3), "the frame was waited for: {:?}", started.elapsed());
    let mut most = (MAX_HELLO as u32).to_le_bytes().to_vec();
    most.resize(4 + MAX_HELLO, 0);
    assert!(refused(most).contains("no message of a handshake"));
    // A message of the handshake out of its turn: named, and no more.
    let e = refused(framed(&Hello::Greet { node: "x".repeat(50_000), nonce: vec![7; 32] }));
    assert!(e.contains("unexpected handshake reply Greet") && e.len() < 300, "{} bytes: {:.300}", e.len(), e);
    // An error in place of an answer: the one a handshake is refused
    // with is told, and any other is no message of a handshake.
    let e = refused(framed(&Msg::Error(Error::Config("peer authentication failed".into()))));
    assert!(e.contains("peer authentication failed"), "{e}");
    let e = refused(framed(&Msg::Error(Error::NotFound { kind: "Cube", name: "C".into() })));
    assert!(e.contains("no message of a handshake"), "{e}");
    // Nothing whole: the node is taken to be down, as before.
    assert!(matches!(answering(cells[..cells.len() / 2].to_vec()), Err(Introduced::Silent(_))));
    assert!(matches!(answering(Vec::new()), Err(Introduced::Silent(_))));

    // The node reached: cells in place of a greeting are refused, with
    // the line a node that fails the handshake gets.
    let reached = Cluster::new(handshake_config("a", "a-secret-nobody-guesses-however-long"));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let admitted = std::thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        admit(&mut Wire::Plain(s), &reached, Instant::now() + HANDSHAKE_DEADLINE).is_some()
    });
    let mut s = Wire::Plain(TcpStream::connect(addr).unwrap());
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(&opening(WIRE_VERSION)).unwrap();
    s.write_all(&cells).unwrap();
    let mut told = [0u8; 8];
    s.read_exact(&mut told).unwrap();
    match read_msg(&mut s).unwrap() {
        Msg::Error(e) => assert!(e.to_string().contains("peer authentication failed")),
        other => panic!("{}", other.kind()),
    }
    assert!(!admitted.join().unwrap());
}

/// A message a node does not expect is named in the error, not written
/// out in it: a message carries cells by the million (an unexpected
/// answer of 4 MB was an error text of 213 MB).
#[test]
fn an_unexpected_message_is_named_not_written_out() {
    let cluster = Cluster::new(handshake_config("a", "a-secret-nobody-guesses-however-long"));
    let cells = Msg::CellsAt { cells: vec![CellValue::Number(1.5); 100_000], positions: Vec::new() };
    let e = serve::answer(&cluster, cells, 1).unwrap_err().to_string();
    assert!(e.contains("unexpected request CellsAt") && e.len() < 100, "{} bytes: {:.200}", e.len(), e);
    // (And where an answer is read: no place writes a message out.)
    for (file, text) in [
        ("mod.rs", include_str!("mod.rs")),
        ("net.rs", include_str!("net.rs")),
        ("serve.rs", include_str!("serve.rs")),
        ("frame.rs", include_str!("frame.rs")),
    ] {
        let written_out = ["{other", ":?}"].concat();
        assert!(!text.contains(&written_out), "{file} writes a message out in an error");
    }
}

/// What node b answers every request with, once a connection has shown
/// the secret: node a's configuration.
pub(super) fn node_b_answering(answer: impl Fn(&Msg) -> Msg + Send + Sync + 'static) -> Arc<Cluster> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let b = Cluster::new(one_of_two("b", addr));
    let answer = Arc::new(answer);
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let Ok(s) = s else { return };
            let (b, answer) = (b.clone(), answer.clone());
            std::thread::spawn(move || {
                let mut s = Wire::Plain(s);
                if admit(&mut s, &b, Instant::now() + HANDSHAKE_DEADLINE).is_none() {
                    return;
                }
                s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                while let Ok(asked) = read_msg(&mut s) {
                    if write_msg(&mut s, &answer(&asked)).is_err() {
                        return;
                    }
                }
            });
        }
    });
    Cluster::new(one_of_two("a", addr))
}

/// What a node reads in answer to its request holds no more cells than
/// it asked for: the values of more places than `ReadCells` named, or a
/// page of more cells than `CubeCells` asked for, are refused by their
/// count, before room is made for them. (A megabyte of frame was 96 MB
/// of values or 49 MB of a page, whatever was asked for.)
#[test]
fn an_answer_holds_no_more_cells_than_were_asked_for() {
    use saltydb_core::CellWrite;
    let a = node_b_answering(|asked| match asked {
        // (Four values and a page of four cells, whatever is asked for;
        // any other request gets the values too.)
        Msg::CubeCells { .. } => {
            Msg::CellPage(vec![CellWrite { coords: vec![1, 2], value: CellValue::Number(2.5) }; 4])
        }
        _ => Msg::CellsAt { cells: vec![CellValue::Number(1.5); 4], positions: Vec::new() },
    });
    let ask = |msg: &Msg| a.call(2, msg, true, Wait::For(Duration::from_secs(5)));
    let read = |places: usize| Msg::ReadCells {
        db: "P".into(),
        cube: "C".into(),
        coords: Places::of(&vec![vec![0 as ElementId, 1]; places]).unwrap(),
        sandbox: None,
        catalog: 0,
    };
    let page = |limit: u64| Msg::CubeCells { db: "P".into(), cube: "C".into(), scan: 0, start: 0, limit };
    assert_eq!((read(4).most_cells(), read(0).most_cells()), (4, 0));
    assert_eq!((page(4).most_cells(), page(0).most_cells(), page(u64::MAX).most_cells()), (4, 1, usize::MAX));
    let total = Msg::ReadTotal {
        db: "P".into(),
        cube: "C".into(),
        coords: vec![0, 1],
        totals: vec![Some(saltydb_core::rules::Total::met(&[2, 3], &[(0, 1.0), (1, -2.0)]).parts()), None],
        telling: false,
        sandbox: None,
        catalog: 0,
    };
    assert_eq!(total.most_cells(), 1);
    assert_eq!(Msg::Ok.most_cells(), usize::MAX);
    assert_eq!(
        Msg::LeafCells { db: "P".into(), cube: "C".into(), under: vec![0], sandbox: None, catalog: 0 }.most_cells(),
        usize::MAX
    );
    for places in [4, 5, 1000] {
        assert!(matches!(ask(&read(places)), Ok(Msg::CellsAt { cells, .. }) if cells.len() == 4), "{places} asked");
    }
    for places in [3, 1, 0] {
        let e = ask(&read(places)).unwrap_err().to_string();
        assert!(e.contains("more than was asked for"), "{places} asked: {e}");
    }
    for limit in [4, 5, 100_000] {
        assert!(matches!(ask(&page(limit)), Ok(Msg::CellPage(cells)) if cells.len() == 4), "a page of {limit}");
    }
    for limit in [3, 1, 0] {
        let e = ask(&page(limit)).unwrap_err().to_string();
        assert!(e.contains("more than was asked for"), "a page of {limit}: {e}");
    }
    // A request that asks for no count of cells is answered as before,
    // also after one that was refused (the bound is the request's own).
    assert!(matches!(ask(&Msg::Ok), Ok(Msg::CellsAt { cells, .. }) if cells.len() == 4));
}

/// What wire version 4 added is told apart on the wire: each message by a
/// name of its own with the fields it is told with, read back as itself and
/// as no other. (Two changes made side by side each raised the version to
/// 4: a message or a field of one name with two meanings would be read as
/// the wrong one.) A change here is a change of the wire: it raises
/// `WIRE_VERSION`, once 4 is released.
#[test]
fn the_messages_of_wire_version_4_are_told_apart() {
    let (db, cube) = (|| "P".to_string(), || "C".to_string());
    let coords = || Places::of(&[vec![0 as ElementId, 1]]).unwrap();
    let totals = || vec![Some(saltydb_core::rules::Total::met(&[2, 3], &[(0, 1.0), (1, -2.0)]).parts()), None];
    let through = || Some(SandboxAt { owner: "u".into(), name: "Plan".into(), revision: 3, there_at: 2 });
    let total = |telling| Msg::ReadTotal {
        db: db(),
        cube: cube(),
        coords: vec![0, 1],
        totals: totals(),
        telling,
        sandbox: through(),
        catalog: 7,
    };
    let cells = || vec![CellValue::Number(1.5)];
    let told = Msg::ReadCellsTelling { db: db(), cube: cube(), coords: coords(), sandbox: through(), catalog: 7 };
    let messages = [
        (
            Msg::ReadCells { db: db(), cube: cube(), coords: coords(), sandbox: None, catalog: 7 },
            "db cube coords sandbox catalog",
        ),
        (told, "db cube coords sandbox catalog"),
        (total(false), "db cube coords totals telling sandbox catalog"),
        (total(true), "db cube coords totals telling sandbox catalog"),
        (Msg::CellsAt { cells: cells(), positions: vec![(1, 2)] }, "cells positions"),
        (Msg::CellsToldAt { cells: cells(), undefined: vec![0], positions: vec![(1, 2)] }, "cells undefined positions"),
        (Msg::CatalogCommitted { db: db() }, "db"),
    ];
    let names =
        ["ReadCells", "ReadCellsTelling", "ReadTotal", "ReadTotal", "CellsAt", "CellsToldAt", "CatalogCommitted"];
    for ((msg, fields), name) in messages.iter().zip(names) {
        let mut buf = Vec::new();
        ciborium::into_writer(msg, &mut buf).unwrap();
        let ciborium::Value::Map(told) = ciborium::from_reader(&buf[..]).unwrap() else { panic!("{name}") };
        let [(ciborium::Value::Text(tag), ciborium::Value::Map(of))] = &told[..] else { panic!("{name}: {told:?}") };
        assert_eq!(tag, name);
        let of: Vec<&str> = of.iter().map(|(k, _)| k.as_text().unwrap()).collect();
        assert_eq!(of, fields.split(' ').collect::<Vec<_>>(), "{name}");
        let read: Msg = ciborium::from_reader(&buf[..]).unwrap();
        assert_eq!(format!("{read:?}"), format!("{msg:?}"));
        assert_eq!(read.kind(), name);
    }
    assert_eq!(WIRE_VERSION, 4);
}
