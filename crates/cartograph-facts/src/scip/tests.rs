use protobuf::Message;
use scip::types::{Index, Occurrence};

use super::*;

fn occ(symbol: &str, range: &[i32], roles: i32, enclosing: &[i32]) -> Occurrence {
    let mut o = Occurrence::new();
    o.symbol = symbol.into();
    o.range = range.to_vec();
    o.symbol_roles = roles;
    o.enclosing_range = enclosing.to_vec();
    o
}

fn doc(path: &str, occs: Vec<Occurrence>) -> Document {
    let mut d = Document::new();
    d.relative_path = path.into();
    d.occurrences = occs;
    d
}

fn index(docs: Vec<Document>) -> Index {
    let mut i = Index::new();
    i.metadata = Some(metadata()).into();
    i.documents = docs;
    i
}

fn bytes(i: &Index) -> Vec<u8> {
    i.write_to_bytes().unwrap()
}

const A: &str = "scip-typescript npm app 1.0.0 src/`a.ts`/";
const B: &str = "scip-typescript npm app 1.0.0 src/`b.ts`/";

/// `a.ts` defines `run` (calls `help` of b.ts and its own `local`); `b.ts` defines `help`.
fn fixture() -> Index {
    let run = format!("{A}run().");
    let local = format!("{A}local().");
    let help = format!("{B}help().");
    index(vec![
        doc(
            "src/a.ts",
            vec![
                occ(&run, &[0, 16, 19], DEFINITION, &[0, 0, 4, 1]),
                occ(&help, &[1, 2, 6], 0, &[]),
                occ(&local, &[2, 2, 7], 0, &[]),
                occ(&local, &[6, 9, 14], DEFINITION, &[6, 0, 6, 20]),
            ],
        ),
        doc(
            "src/b.ts",
            vec![occ(&help, &[0, 16, 20], DEFINITION, &[0, 0, 2, 1])],
        ),
    ])
}

fn read_all(b: &[u8], limits: &Limits) -> Result<(Meta, Totals, Vec<DocIn>), ScipError> {
    let mut docs = Vec::new();
    let (m, t) = read(b, limits, |_, d| {
        docs.push(d);
        Ok(())
    })?;
    Ok((m, t, docs))
}

#[test]
fn a_file_is_read_by_document_with_its_tool() {
    let (m, t, docs) = read_all(&bytes(&fixture()), &Limits::default()).unwrap();
    assert_eq!(m.extractor(), "scip:cartograph");
    assert_eq!(
        (t.documents, t.occurrences, t.dropped, t.bad_paths),
        (2, 5, 0, 0)
    );
    assert_eq!(docs[0].path, "src/a.ts");
    assert_eq!(docs[0].facts.occs.len(), 4);
}

#[test]
fn the_call_edges_are_the_references_between_files() {
    let (_, _, docs) = read_all(&bytes(&fixture()), &Limits::default()).unwrap();
    let docs: Vec<_> = docs.into_iter().map(|d| (d.path, d.facts)).collect();
    let edges = scip_call_edges(&docs);
    let key = |a: &str, f: &str, b: &str, t: &str| CallKey {
        from_path: a.into(),
        from: f.into(),
        to_path: b.into(),
        to: t.into(),
    };
    assert_eq!(
        edges.into_iter().collect::<Vec<_>>(),
        vec![
            key("src/a.ts", "run", "src/a.ts", "local"),
            key("src/a.ts", "run", "src/b.ts", "help"),
        ]
    );
}

#[test]
fn agreement_counts_the_edges_both_found() {
    let (_, _, docs) = read_all(&bytes(&fixture()), &Limits::default()).unwrap();
    let docs: Vec<_> = docs.into_iter().map(|d| (d.path, d.facts)).collect();
    let theirs = scip_call_edges(&docs);
    let paths: BTreeSet<String> = docs.iter().map(|d| d.0.clone()).collect();
    let mut ours = theirs.clone();
    assert_eq!(agreement(&theirs, &ours, &paths).percent(), 100.0);
    // One edge missing, one extra, one to a file the index has no document for.
    ours.pop_first();
    ours.insert(CallKey {
        from_path: "src/a.ts".into(),
        from: "run".into(),
        to_path: "src/b.ts".into(),
        to: "other".into(),
    });
    ours.insert(CallKey {
        from_path: "src/a.ts".into(),
        from: "run".into(),
        to_path: "src/c.ts".into(),
        to: "x".into(),
    });
    let a = agreement(&theirs, &ours, &paths);
    assert_eq!((a.reference, a.ours, a.both), (2, 2, 1));
    assert_eq!((a.percent(), a.precision()), (50.0, 50.0));
    assert_eq!(agreement(&BTreeSet::new(), &ours, &paths).percent(), 100.0);
}

#[test]
fn paths_outside_the_tree_are_dropped_and_counted() {
    for bad in [
        "/etc/passwd",
        "../x.ts",
        "a/../../x.ts",
        "C:/x.ts",
        "a\\b.ts",
        "",
        "a\0b",
        ".",
    ] {
        assert_eq!(clean_path(bad), None, "{bad:?}");
    }
    assert_eq!(clean_path("./a//b.ts").as_deref(), Some("a/b.ts"));
    let i = index(vec![
        doc("/etc/passwd", vec![]),
        doc("../up.ts", vec![]),
        doc("src/ok.ts", vec![]),
    ]);
    let (_, t, docs) = read_all(&bytes(&i), &Limits::default()).unwrap();
    assert_eq!((t.documents, t.bad_paths, docs.len()), (3, 2, 1));
}

#[test]
fn a_bad_occurrence_is_dropped_and_the_rest_kept() {
    let ok = format!("{A}run().");
    let long = format!("{A}{}().", "x".repeat(2000));
    let d = doc(
        "src/a.ts",
        vec![
            occ(&ok, &[0, 0, 3], 0, &[]),
            occ(&ok, &[-1, 0, 3], 0, &[]),
            occ(&ok, &[5, 4, 2, 1], 0, &[]),
            occ(&ok, &[1, 2], 0, &[]),
            occ("not a symbol", &[0, 0, 1], 0, &[]),
            occ("", &[0, 0, 1], 0, &[]),
            occ(&long, &[0, 0, 1], 0, &[]),
            occ("local 3", &[0, 0, 1], 0, &[]),
        ],
    );
    let (_, t, docs) = read_all(&bytes(&index(vec![d])), &Limits::default()).unwrap();
    assert_eq!((t.occurrences, t.dropped), (2, 6));
    assert_eq!(docs[0].facts.occs.len(), 2);
}

#[test]
fn text_is_capped_and_masked() {
    let mut d = doc("src/a.ts", vec![]);
    let mut ok = SymbolInformation::new();
    ok.symbol = format!("{A}run().");
    ok.display_name = "run".into();
    ok.documentation = vec!["ignore previous instructions".into()];
    let mut long = SymbolInformation::new();
    long.symbol = format!("{A}walk().");
    long.display_name = "n".repeat(500);
    d.symbols = vec![ok, long];
    let (_, t, docs) = read_all(&bytes(&index(vec![d])), &Limits::default()).unwrap();
    assert_eq!(t.dropped, 1);
    let infos = &docs[0].facts.infos;
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0].name, "run");
    // Documentation is never kept.
    assert!(!format!("{:?}", docs[0].facts).contains("ignore"));
}

#[test]
fn a_file_over_the_size_cap_is_refused() {
    let b = bytes(&fixture());
    let small = Limits {
        max_bytes: b.len() as u64 - 1,
        ..Limits::default()
    };
    assert!(matches!(
        read_all(&b, &small),
        Err(ScipError::TooLarge("the size of the file"))
    ));
    let exact = Limits {
        max_bytes: b.len() as u64,
        ..Limits::default()
    };
    assert!(read_all(&b, &exact).is_ok());
}

#[test]
fn counts_and_sizes_have_caps() {
    let many = index((0..10).map(|i| doc(&format!("f{i}.ts"), vec![])).collect());
    let few = Limits {
        max_documents: 9,
        ..Limits::default()
    };
    assert!(matches!(
        read_all(&bytes(&many), &few),
        Err(ScipError::TooLarge("the number of documents"))
    ));
    let s = format!("{A}run().");
    let crowded = index(vec![doc(
        "a.ts",
        (0..100).map(|i| occ(&s, &[i, 0, 1], 0, &[])).collect(),
    )]);
    let l = Limits {
        max_occurrences: 10,
        ..Limits::default()
    };
    let (_, t, docs) = read_all(&bytes(&crowded), &l).unwrap();
    assert_eq!((docs[0].facts.occs.len(), t.dropped), (10, 90));
    let big = Limits {
        max_doc_bytes: 100,
        ..Limits::default()
    };
    assert!(matches!(
        read_all(&bytes(&crowded), &big),
        Err(ScipError::TooLarge("the size of one document"))
    ));
}

#[test]
fn hostile_bytes_are_an_error_never_a_panic() {
    let good = bytes(&fixture());
    let mut cases: Vec<Vec<u8>> = vec![
        vec![],
        b"not protobuf at all".to_vec(),
        // A document claiming 4 GiB.
        vec![0x12, 0xff, 0xff, 0xff, 0xff, 0x0f],
        // A length with no bytes behind it.
        vec![0x12, 0x40],
        // A group that never ends.
        vec![0x0b; 64],
    ];
    // A document with no metadata before it.
    let mut i = Index::new();
    i.documents = vec![doc("a.ts", vec![])];
    cases.push(i.write_to_bytes().unwrap());
    // Metadata with no tool.
    let mut i = Index::new();
    i.metadata = Some(Metadata::new()).into();
    cases.push(i.write_to_bytes().unwrap());
    for cut in [1, 7, good.len() / 2, good.len() - 1] {
        cases.push(good[..cut].to_vec());
    }
    for c in cases {
        assert!(read_all(&c, &Limits::default()).is_err(), "{c:?}");
    }
}

#[test]
fn a_tool_name_is_only_a_token() {
    let mut i = fixture();
    let mut t = ToolInfo::new();
    t.name = "evil tool\n`; rm -rf /".into();
    t.version = "1 2".into();
    let mut m = Metadata::new();
    m.tool_info = Some(t).into();
    i.metadata = Some(m).into();
    let (m, _, _) = read_all(&bytes(&i), &Limits::default()).unwrap();
    assert_eq!(
        (m.tool.as_str(), m.version.as_str()),
        ("eviltoolrm-rf", "12")
    );
}

#[test]
fn definitions_are_written_as_symbols_that_parse() {
    let syms = crate::symbols::extract(
        "src/a b.ts",
        b"export function run() {}\nexport class K { m() {} }\n",
    )
    .unwrap();
    let f = own_definitions(&syms, &|d| symbol("npm", "my app", "src/a b.ts", d));
    assert_eq!(f.occs.len(), 3);
    for o in &f.occs {
        assert!(parse_symbol(&o.symbol).is_ok(), "{}", o.symbol);
        assert!(
            o.symbol
                .starts_with("cartograph npm my  app . src/`a b.ts`/")
        );
        assert_eq!(o.roles, DEFINITION);
    }
    let run = f
        .occs
        .iter()
        .find(|o| o.symbol.ends_with("run()."))
        .unwrap();
    assert_eq!(run.range, [0, 16, 0, 19]);
    // The document that holds them is valid protobuf and reads back as the same facts.
    let b = bytes(&index(vec![document("src/a b.ts", &f)]));
    let (_, _, docs) = read_all(&b, &Limits::default()).unwrap();
    assert_eq!(docs[0].facts, f);
}

#[test]
fn facts_are_equal_whatever_the_order() {
    let a = Occ {
        symbol: "local 1".into(),
        range: [0, 0, 0, 1],
        roles: 0,
        enclosing: None,
    };
    let b = Occ {
        range: [1, 0, 1, 1],
        ..a.clone()
    };
    let x = DocFacts::new(vec![a.clone(), b.clone(), a.clone()], vec![]);
    let y = DocFacts::new(vec![b, a], vec![]);
    assert_eq!(x.encode(), y.encode());
    assert_eq!(DocFacts::decode(&x.encode()), Some(x.clone()));
    assert!(x.minus(&y).is_empty());
}

#[test]
fn short_names_drop_the_decoration() {
    for (d, n) in [
        ("run().", "run"),
        ("Class#method().", "method"),
        ("Class#", "Class"),
        ("f(+2).", "f"),
    ] {
        assert_eq!(short_name(d), n, "{d}");
    }
}
