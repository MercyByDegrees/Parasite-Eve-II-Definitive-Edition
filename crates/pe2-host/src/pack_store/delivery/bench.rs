use super::*;

#[test]
#[ignore = "live transfer benchmark using two locally configured discs and disposable storage"]
fn bench_ranges() {
    let root = crate::paths::user_dir();
    assert_eq!(root.file_name().unwrap(), "bench");
    let config = std::fs::read_to_string(std::env::var_os("PE2_TEST_CONFIG").unwrap()).unwrap();
    let doc = config.parse::<toml_edit::DocumentMut>().unwrap();
    let paths = ["disc1", "disc2"].map(|k| doc["discs"][k].as_str().unwrap().to_string());
    let key = disc_key(&paths).unwrap();
    let origin = origin().unwrap();
    let release = catalog::latest(origin).expect("no verified online release");
    let stop = AtomicBool::new(false);
    for (round, order) in [[1, 4, 2, 8], [8, 2, 4, 1], [2, 1, 8, 4]].into_iter().enumerate() {
        for workers in order {
            let agent: ureq::Agent = ureq::Agent::config_builder()
                .max_redirects(0)
                .timeout_global(Some(Duration::from_secs(75)))
                .build()
                .into();
            let path = root.join(format!("trial-{}-{}-{}.tmp", std::process::id(), round, workers));
            let file = File::options().create_new(true).write(true).read(true).open(&path).unwrap();
            const N: usize = 16;
            file.set_len(N as u64 * CHUNK).unwrap();
            let next = std::sync::atomic::AtomicUsize::new(0);
            let start = std::time::Instant::now();
            std::thread::scope(|s| {
                for _ in 0..workers {
                    s.spawn(|| {
                        let mut out = File::options().read(true).write(true).open(&path).unwrap();
                        loop {
                            let i = next.fetch_add(1, Ordering::Relaxed);
                            if i >= N {
                                break;
                            }
                            let offset = i as u64 * CHUNK;
                            receive(&release, &agent, origin, &key, &mut out, offset, &stop, &|_, _| {}).unwrap();
                            assert!(valid_chunk(&mut out, offset, CHUNK, &release.chunks[i]).unwrap());
                        }
                    });
                }
            });
            let duration = start.elapsed().as_secs_f64();
            eprintln!("RUN {} {} {:.3} {:.2}", round + 1, workers, duration, N as f64 * CHUNK as f64 / 1e6 / duration);
            drop(file);
            std::fs::remove_file(path).unwrap();
        }
    }
}
