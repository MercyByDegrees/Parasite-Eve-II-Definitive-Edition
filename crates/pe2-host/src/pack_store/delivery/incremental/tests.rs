use super::*;
use std::io::BufRead;

#[test]
fn truncated_or_wrong_layout_never_supplies_a_plan() {
    let old = File::open(std::env::current_exe().unwrap()).unwrap();
    let target = Release::baseline();
    let prefix = format!("PE2DE-LAYOUT-1\n{}\n", target.sha);
    for tail in [&b""[..], &[1, 0, 0], &[255; 4], &[1, 0, 0, 0, 42]] {
        let data = [prefix.as_bytes(), tail].concat();
        assert!(Plan::new(&target, &old, &target, data).is_none());
    }
}

#[test]
fn mixed_sources_resume_inside_old_and_new_payloads() {
    let plan = Plan {
        old: Mutex::new(File::open(std::env::current_exe().unwrap()).unwrap()),
        layout: b"abc".to_vec(),
        spans: vec![
            Span { start: 0, end: 3, source: Source::Literal(0) },
            Span { start: 3, end: 8, source: Source::Old(55) },
            Span { start: 8, end: 11, source: Source::Network },
            Span { start: 11, end: 20, source: Source::Old(77) },
        ],
    };
    assert!(matches!(plan.piece(1, 10), (Source::Literal(1), 3)));
    assert!(matches!(plan.piece(6, 7), (Source::Old(58), 7)));
    assert!(matches!(plan.piece(9, 15), (Source::Network, 11)));
    assert_eq!(plan.network_bytes(6, 10), 2);
    assert_eq!(plan.network_bytes(10, 20), 1);
    assert_eq!(plan.network_bytes(11, 20), 0);
}

#[test]
fn damaged_local_payload_is_replaced_with_verified_network_bytes() {
    let socket = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let origin = format!("http://{}", socket.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for path in ["/challenge", "/pack"] {
            let (mut conn, _) = socket.accept().unwrap();
            let mut lines = io::BufReader::new(&conn).lines();
            assert_eq!(lines.next().unwrap().unwrap().split_whitespace().nth(1), Some(path));
            for line in lines {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            if path == "/challenge" {
                write!(conn, "HTTP/1.1 200 OK\r\nContent-Length: 111\r\nConnection: close\r\n\r\n{}", "a".repeat(111))
                    .unwrap();
            } else {
                write!(conn, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-3/4\r\nContent-Length: 4\r\nConnection: close\r\n\r\ngood").unwrap();
            }
        }
    });
    let mut release = Release::baseline();
    release.size = 4;
    release.chunks = vec![format!("{:x}", Sha256::digest(b"good"))];
    let path = std::env::temp_dir().join(format!("pe2-repair-{}.part", std::process::id()));
    let mut file = File::options().create_new(true).read(true).write(true).open(&path).unwrap();
    let plan = Plan {
        old: Mutex::new(File::open(std::env::current_exe().unwrap()).unwrap()),
        layout: vec![],
        spans: vec![Span { start: 0, end: 4, source: Source::Old(0) }],
    };
    let agent: ureq::Agent = ureq::Agent::config_builder().proxy(None).build().into();
    let reports = Mutex::new(Vec::new());
    ranges::fetch(
        &release,
        &agent,
        &origin,
        &[0; 32],
        &mut file,
        &path,
        None,
        Some(&plan),
        &AtomicBool::new(false),
        &|done, total| reports.lock().unwrap().push((done, total)),
        &|_, _, _| {},
    )
    .unwrap();
    server.join().unwrap();
    drop(file);
    assert_eq!(std::fs::read(&path).unwrap(), b"good");
    std::fs::remove_file(path).unwrap();
    assert_eq!(reports.into_inner().unwrap(), [(0, 0), (0, 4), (4, 4)]);
}
