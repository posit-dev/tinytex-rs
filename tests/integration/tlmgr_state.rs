//! The state the process keeps per distribution (robustness plan, Phase 5):
//! when the "update done" and "TeX Live too old" flags are set and cleared,
//! and the lock around the read-only `search` and `info`.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, SystemTime};

use tempfile::TempDir;
use tinytex::log::SearchTerm;
use tinytex::test_support::{FakeTex, Reply};
use tinytex::{Config, Distribution, Kind, NullObserver, Tlmgr, UpdateOpts, UpdateOutcome};

use super::tlmgr_model::{dist, fake, fixture, model};

fn pkgs(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

const TOO_OLD: &str = "Local TeX Live (2025) is older than remote repository (2026)";

/// Installs `new` with `present` already there, so `Auto` updates first;
/// returns how many `tlmgr update` calls ran.
fn install_updates(d: &Distribution, present: &str, new: &str, failing_update: bool) -> usize {
    let m = model(&[present], &[new], &[]);
    let x = fake(&m);
    if failing_update {
        m.raw("update", fixture("update-self-unreachable"));
    }
    let cfg = Config::default();
    Tlmgr::new(d, &cfg, &x, &NullObserver)
        .install(&pkgs(&[present, new]))
        .unwrap();
    x.count("tlmgr update")
}

#[test]
fn a_failed_update_is_retried_by_the_next_install_and_a_successful_one_is_not() {
    let d = dist("state-retry");
    assert_eq!(install_updates(&d, "p", "a", true), 1, "first install");
    assert_eq!(
        install_updates(&d, "p", "b", false),
        1,
        "the failed update did not count"
    );
    assert_eq!(
        install_updates(&d, "p", "c", false),
        0,
        "the successful update did"
    );
}

#[test]
fn set_repository_clears_both_flags() {
    let cfg = Config::default();
    // `update_done`.
    let d = dist("state-setrepo-done");
    assert_eq!(install_updates(&d, "p", "a", false), 1);
    assert_eq!(install_updates(&d, "p", "b", false), 0);
    Tlmgr::new(&d, &cfg, &FakeTex::new(), &NullObserver)
        .set_repository("https://other.example/tlnet")
        .unwrap();
    assert_eq!(install_updates(&d, "p", "c", false), 1);

    // `too_old`.
    let d = dist("state-setrepo-old");
    let x = FakeTex::new();
    x.reply("tlmgr", &["update"], Reply::code(1).stderr(TOO_OLD));
    let t = Tlmgr::new(&d, &cfg, &x, &NullObserver);
    assert!(matches!(
        t.update(UpdateOpts::default()).unwrap(),
        UpdateOutcome::TexLiveTooOld { .. }
    ));
    t.set_repository("https://frozen.example/2025/tlnet-final")
        .unwrap();
    let x = FakeTex::new();
    let r = Tlmgr::new(&d, &cfg, &x, &NullObserver)
        .update(UpdateOpts::default())
        .unwrap();
    assert!(matches!(r, UpdateOutcome::Updated { .. }), "{r:?}");
    assert_eq!(x.count("tlmgr update"), 1);
}

/// A real root whose `tlpkg/texlive.tlpdb` exists, for the change check.
fn tree() -> (TempDir, Distribution, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("TinyTeX");
    let bin_dir = root.join("bin").join("x86_64-linux");
    std::fs::create_dir_all(&bin_dir).unwrap();
    std::fs::create_dir_all(root.join("tlpkg")).unwrap();
    let tlpdb = root.join("tlpkg").join("texlive.tlpdb");
    std::fs::write(&tlpdb, "name 00texlive.installation\n").unwrap();
    let d = Distribution {
        tlmgr: bin_dir.join("tlmgr"),
        bin_dir,
        root: Some(root),
        kind: Kind::TinyTeX,
    };
    (tmp, d, tlpdb)
}

/// Gives `path` a new modification time, as another process rewriting it
/// would (no sleep: the time is set, not waited for).
fn touch(path: &Path, secs_ago: u64) {
    let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(secs_ago))
        .unwrap();
}

#[test]
fn a_texlive_tlpdb_changed_from_outside_clears_the_flags_but_our_own_installs_do_not() {
    let (_tmp, d, tlpdb) = tree();
    let cfg = Config::default();
    // An install that rewrites `texlive.tlpdb`, as tlmgr does.
    let install_rewriting = |present: &str, new: &str| {
        let m = model(&[present], &[new], &[]);
        let x = fake(&m);
        m.raw(
            "install",
            Reply::ok().creates(&tlpdb, format!("name 00texlive.installation\nname {new}\n")),
        );
        Tlmgr::new(&d, &cfg, &x, &NullObserver)
            .install(&pkgs(&[present, new]))
            .unwrap();
        x.count("tlmgr update")
    };
    assert_eq!(install_rewriting("p", "a"), 1);
    assert_eq!(
        install_rewriting("p", "b"),
        0,
        "our own install changed the file; still once per process"
    );
    // Someone else changes the tree (a reinstall, a manual `tlmgr`).
    touch(&tlpdb, 3600);
    assert_eq!(install_rewriting("p", "c"), 1, "the flag was cleared");

    // The same for `too_old`.
    let x = FakeTex::new();
    x.reply("tlmgr", &["update"], Reply::code(1).stderr(TOO_OLD));
    let t = Tlmgr::new(&d, &cfg, &x, &NullObserver);
    // `update_done` is set, so clear it from outside first.
    touch(&tlpdb, 7200);
    assert!(matches!(
        t.update(UpdateOpts::default()).unwrap(),
        UpdateOutcome::TexLiveTooOld { .. }
    ));
    touch(&tlpdb, 10800);
    let x = FakeTex::new();
    let r = Tlmgr::new(&d, &cfg, &x, &NullObserver)
        .update(UpdateOpts::default())
        .unwrap();
    assert!(matches!(r, UpdateOutcome::Updated { .. }), "{r:?}");
}

/// Runs `f` on another thread and fails if it does not return in time: a
/// lock that `install` takes twice would wait forever.
fn within<T: Send + 'static>(what: &str, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs(20))
        .unwrap_or_else(|_| panic!("{what} did not return: it waits on itself"))
}

#[test]
fn install_does_not_wait_on_its_own_info_or_search() {
    let out = within("install", || {
        let d = dist("state-reentrant");
        let x = fake(&model(&["p"], &["a"], &[]));
        let cfg = Config::default();
        Tlmgr::new(&d, &cfg, &x, &NullObserver)
            .install(&pkgs(&["p", "a"]))
            .unwrap()
    });
    assert_eq!(out.installed, ["a"]);
    // `is_installed` and `packages_for_log` take the lock themselves.
    within("is_installed", || {
        let d = dist("state-reentrant-2");
        let x = fake(&model(&["p"], &[], &[]));
        let cfg = Config::default();
        Tlmgr::new(&d, &cfg, &x, &NullObserver)
            .is_installed("p")
            .unwrap()
    });
}

/// Starts a slow install of `a` on `d`, runs `read` while it holds the
/// lock, and returns the order in which the two finished.
fn order_against_a_slow_install(name: &str, read: impl Fn(&Tlmgr) + Sync) -> Vec<&'static str> {
    let cfg = Config::default();
    let d = dist(name);
    let m = model(&[], &["a"], &[]);
    m.raw("install", Reply::ok().delayed(Duration::from_millis(300)));
    let slow = fake(&m);
    let reader = FakeTex::new();
    let order = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|s| {
        s.spawn(|| {
            Tlmgr::new(&d, &cfg, &slow, &NullObserver)
                .install(&pkgs(&["a"]))
                .unwrap();
            order.lock().unwrap().push("install");
        });
        std::thread::sleep(Duration::from_millis(80));
        read(&Tlmgr::new(&d, &cfg, &reader, &NullObserver));
        order.lock().unwrap().push("read");
    });
    order.into_inner().unwrap()
}

#[test]
fn info_waits_for_an_install_in_progress() {
    let order = order_against_a_slow_install("state-lock-info", |t| {
        t.info(&pkgs(&["zzz"]), &["name"], true).unwrap();
    });
    assert_eq!(order, ["install", "read"]);
}

#[test]
fn search_waits_for_an_install_in_progress() {
    let order = order_against_a_slow_install("state-lock-search", |t| {
        t.search_file(&SearchTerm::File("/zzz.sty".into())).unwrap();
    });
    assert_eq!(order, ["install", "read"]);
}
