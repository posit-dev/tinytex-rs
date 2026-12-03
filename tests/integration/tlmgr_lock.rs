//! The install lock under threads.

use std::sync::Arc;
use std::time::Duration;

use tinytex::test_support::{FakeTex, Reply};
use tinytex::{Config, NullObserver, Tlmgr, UpdateOpts, UpdateOutcome};

use super::tlmgr_model::{dist, fake, model, without_info};

fn pkgs(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn two_threads_needing_the_same_package_install_it_once() {
    let cfg = Config::default();
    let d = dist("lock-recheck");
    let m = model(&[], &["a"], &[]);
    // The first thread's install is slow: it installs into the model, then
    // sleeps, so the second thread waits on the lock.
    let slow = {
        let m = Arc::clone(&m);
        FakeTex::new().with_handler(move |spec| {
            let args: Vec<String> = spec
                .args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            if args.first().is_some_and(|a| a == "install") {
                m.installed.lock().unwrap().insert("a".to_owned());
                return Some(Reply::ok().delayed(Duration::from_millis(250)));
            }
            if args.iter().any(|a| a == "info") {
                let have = m.installed.lock().unwrap().contains("a");
                return Some(Reply::ok().stdout(if have { "a\n" } else { "" }));
            }
            None
        })
    };
    let waiter = fake(&m);
    let out2 = std::thread::scope(|s| {
        let h1 = s.spawn(|| {
            Tlmgr::new(&d, &cfg, &slow, &NullObserver)
                .install(&pkgs(&["a"]))
                .unwrap()
        });
        std::thread::sleep(Duration::from_millis(60));
        let out2 = Tlmgr::new(&d, &cfg, &waiter, &NullObserver)
            .install(&pkgs(&["a"]))
            .unwrap();
        h1.join().unwrap();
        out2
    });
    // One `install` in the recorded sequences of both threads together: the
    // second thread found the package present after it took the lock, and R's
    // algorithm (an update, then a second install) did not run for it.
    assert_eq!(
        slow.count("tlmgr install") + waiter.count("tlmgr install"),
        1
    );
    assert_eq!(waiter.count("tlmgr install"), 0, "{:?}", waiter.lines());
    assert!(
        without_info(waiter.lines()).is_empty(),
        "no update either: {:?}",
        waiter.lines()
    );
    assert_eq!(out2.already_present, ["a"]);
}

#[test]
fn a_poisoned_lock_is_recovered() {
    let cfg = Config::default();
    let d = dist("lock-poison");
    let panicking = FakeTex::new().with_handler(|spec| {
        if spec.args.iter().any(|a| a == "install") {
            panic!("a mock that panics while the lock is held");
        }
        None
    });
    let r = std::thread::scope(|s| {
        s.spawn(|| Tlmgr::new(&d, &cfg, &panicking, &NullObserver).install(&pkgs(&["a"])))
            .join()
    });
    assert!(r.is_err(), "the thread panicked");

    let x = fake(&model(&[], &["a"], &[]));
    let out = Tlmgr::new(&d, &cfg, &x, &NullObserver)
        .install(&pkgs(&["a"]))
        .unwrap();
    assert_eq!(out.installed, ["a"]);
}

#[test]
fn the_too_old_flag_is_shared_by_threads_while_the_tree_is_unchanged() {
    let cfg = Config::default();
    let d = dist("lock-tooold");
    let x1 = FakeTex::new();
    x1.reply(
        "tlmgr",
        &["update"],
        Reply::code(1).stderr("Local TeX Live (2023) is older than remote repository (2024)"),
    );
    std::thread::scope(|s| {
        s.spawn(|| {
            let r = Tlmgr::new(&d, &cfg, &x1, &NullObserver)
                .update(UpdateOpts::default())
                .unwrap();
            assert!(matches!(r, UpdateOutcome::TexLiveTooOld { .. }));
        })
        .join()
        .unwrap();
    });
    // Another thread, then another "compile" later on the same thread: both
    // see the flag and run nothing.
    for _ in 0..2 {
        let x = FakeTex::new();
        let r = std::thread::scope(|s| {
            s.spawn(|| {
                Tlmgr::new(&d, &cfg, &x, &NullObserver)
                    .update(UpdateOpts::default())
                    .unwrap()
            })
            .join()
            .unwrap()
        });
        assert!(matches!(
            r,
            UpdateOutcome::TexLiveTooOld {
                local: 2023,
                remote: 2024
            }
        ));
        assert!(x.calls().is_empty());
    }
}

// ---------- across processes ----------
//
// The competing processes are copies of this test binary: the parent re-runs
// itself with `--exact tlmgr_lock::cross_process_child` and the `TLOCK_*`
// variables below, and the child takes the lock through the public `Tlmgr`
// API with a `FakeTex` whose `tlmgr install` logs `start`/`end` lines to a
// shared file around a sleep. The "installation" is a marker file in the root,
// so a second process can see what the first one did.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use tinytex::{Distribution, Kind, TlmgrError};

const CHILD_TEST: &str = "tlmgr_lock::cross_process_child";

fn real_dist(root: &Path) -> Distribution {
    let bin_dir = root.join("bin").join("x86_64-linux");
    Distribution {
        tlmgr: bin_dir.join("tlmgr"),
        bin_dir,
        root: Some(root.to_path_buf()),
        kind: Kind::TinyTeX,
    }
}

/// A root with the directories `Tlmgr` looks for (`bin/<arch>`, `tlpkg`).
fn make_root() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    fs::create_dir_all(t.path().join("bin").join("x86_64-linux")).unwrap();
    fs::create_dir_all(t.path().join("tlpkg")).unwrap();
    t
}

fn log_line(log: &Path, line: &str) {
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .unwrap();
    writeln!(f, "{line}").unwrap();
}

/// A `tlmgr` whose `install` logs `start`/`end <id> <pkg>` around `hold` and
/// then creates `<root>/installed-<pkg>`; `info` reads that marker.
fn logging_tlmgr(root: &Path, log: &Path, id: &str, hold: Duration) -> FakeTex {
    let (root, log, id) = (root.to_path_buf(), log.to_path_buf(), id.to_owned());
    FakeTex::new().with_handler(move |spec| {
        let args: Vec<String> = spec
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let pkg = args.last()?.clone();
        let marker = root.join(format!("installed-{pkg}"));
        if args.iter().any(|a| a == "info") {
            return Some(if marker.exists() {
                Reply::ok().stdout(format!("{pkg}\n"))
            } else {
                Reply::code(1).stderr(format!("tlmgr: package {pkg} not locally!\n"))
            });
        }
        if args.first().is_some_and(|a| a == "install") {
            log_line(&log, &format!("start {id} {pkg}"));
            std::thread::sleep(hold);
            fs::write(&marker, b"").unwrap();
            log_line(&log, &format!("end {id} {pkg}"));
            return Some(Reply::ok());
        }
        None
    })
}

/// The child half: does nothing unless the parent set the variables.
#[test]
fn cross_process_child() {
    let Ok(root) = std::env::var("TLOCK_ROOT") else {
        return;
    };
    let log = PathBuf::from(std::env::var("TLOCK_LOG").unwrap());
    let id = std::env::var("TLOCK_ID").unwrap();
    let pkg = std::env::var("TLOCK_PKG").unwrap();
    let hold_ms: u64 = std::env::var("TLOCK_HOLD_MS").unwrap().parse().unwrap();
    let root = PathBuf::from(root);
    let x = logging_tlmgr(&root, &log, &id, Duration::from_millis(hold_ms));
    let cfg = Config::default();
    Tlmgr::new(&real_dist(&root), &cfg, &x, &NullObserver)
        .install(&pkgs(&[&pkg]))
        .unwrap();
}

/// A child process that is killed when dropped, so a failed assertion cannot
/// leave a holder running.
struct Reaped(Child);

impl Reaped {
    fn kill(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Reaped {
    fn drop(&mut self) {
        self.kill();
    }
}

fn spawn_child(root: &Path, log: &Path, id: &str, pkg: &str, hold_ms: u64) -> Reaped {
    Reaped(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", CHILD_TEST, "--nocapture"])
            .env("TLOCK_ROOT", root)
            .env("TLOCK_LOG", log)
            .env("TLOCK_ID", id)
            .env("TLOCK_PKG", pkg)
            .env("TLOCK_HOLD_MS", hold_ms.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

fn read_log(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn wait_for_line(log: &Path, prefix: &str) {
    let t = Instant::now();
    while !read_log(log).iter().any(|l| l.starts_with(prefix)) {
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "no `{prefix}` line in {:?}",
            read_log(log)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn installs_in_separate_processes_do_not_overlap() {
    let root = make_root();
    let log = root.path().join("log.txt");
    let children: Vec<Reaped> = (0..4)
        .map(|i| spawn_child(root.path(), &log, &i.to_string(), &format!("p{i}"), 300))
        .collect();
    for mut c in children {
        assert!(c.0.wait().unwrap().success());
    }
    let lines = read_log(&log);
    assert_eq!(lines.len(), 8, "{lines:?}");
    // Strictly start, end, start, end ..., each pair from one process.
    for pair in lines.chunks(2) {
        let (s, e) = (pair[0].split(' ').collect::<Vec<_>>(), &pair[1]);
        assert_eq!(s[0], "start", "{lines:?}");
        assert_eq!(*e, format!("end {} {}", s[1], s[2]), "{lines:?}");
    }
}

#[test]
fn a_killed_holder_releases_the_lock() {
    let root = make_root();
    let log = root.path().join("log.txt");
    let mut holder = spawn_child(root.path(), &log, "holder", "held", 120_000);
    wait_for_line(&log, "start holder");
    holder.kill();

    let x = logging_tlmgr(root.path(), &log, "survivor", Duration::ZERO);
    let cfg = Config::default();
    let t = Instant::now();
    let out = Tlmgr::new(&real_dist(root.path()), &cfg, &x, &NullObserver)
        .install(&pkgs(&["other"]))
        .unwrap();
    assert_eq!(out.installed, ["other"]);
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
}

#[test]
fn a_waiter_in_this_process_stops_when_interrupted() {
    let root = make_root();
    let log = root.path().join("log.txt");
    let mut holder = spawn_child(root.path(), &log, "holder", "held", 120_000);
    wait_for_line(&log, "start holder");

    let x = logging_tlmgr(root.path(), &log, "waiter", Duration::ZERO);
    let cfg = Config::default();
    let t = Instant::now();
    // The host cancels 300 ms into the wait. Without a cross-process lock the
    // install would run at once and succeed.
    let err = std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            x.set_interrupted(true);
        });
        Tlmgr::new(&real_dist(root.path()), &cfg, &x, &NullObserver)
            .install(&pkgs(&["other"]))
            .unwrap_err()
    });
    assert!(
        t.elapsed() >= Duration::from_millis(250),
        "{:?}",
        t.elapsed()
    );
    holder.kill();
    assert!(matches!(err, TlmgrError::Interrupted), "{err:?}");
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
    assert!(
        !read_log(&log).iter().any(|l| l.starts_with("start waiter")),
        "the waiter must not have run tlmgr install"
    );
}

#[test]
fn the_second_process_finds_the_package_the_first_installed() {
    let root = make_root();
    let log = root.path().join("log.txt");
    let a = spawn_child(root.path(), &log, "a", "same", 300);
    wait_for_line(&log, "start a");
    let b = spawn_child(root.path(), &log, "b", "same", 300);
    for mut c in [a, b] {
        assert!(c.0.wait().unwrap().success());
    }
    let installs = read_log(&log)
        .iter()
        .filter(|l| l.starts_with("start"))
        .count();
    assert_eq!(installs, 1, "{:?}", read_log(&log));
}

#[test]
fn a_root_where_the_lock_file_cannot_be_created_locks_in_process_only() {
    let root = make_root();
    // A directory at the lock file's path: opening it as a file fails on every
    // platform, which stands in for a read-only tree.
    fs::create_dir(root.path().join(".tinytex-rs.lock")).unwrap();
    let log = root.path().join("log.txt");
    let cfg = Config::default();
    let d = real_dist(root.path());
    // Still serialized in this process, and still works.
    std::thread::scope(|s| {
        for i in 0..3 {
            let (d, cfg, log, root) = (&d, &cfg, &log, root.path());
            s.spawn(move || {
                let x = logging_tlmgr(root, log, &i.to_string(), Duration::from_millis(100));
                Tlmgr::new(d, cfg, &x, &NullObserver)
                    .install(&pkgs(&[&format!("q{i}")]))
                    .unwrap();
            });
        }
    });
    let lines = read_log(&log);
    assert_eq!(lines.len(), 6, "{lines:?}");
    for pair in lines.chunks(2) {
        assert!(
            pair[0].starts_with("start") && pair[1].starts_with("end"),
            "{lines:?}"
        );
    }
}
