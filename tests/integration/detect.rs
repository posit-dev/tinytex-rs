//! Detection over temporary directory layouts, `tex_live_year`, `is_writable`.

use std::cell::RefCell;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::Mutex;

use tempfile::TempDir;
use tinytex::detect::{DetectError, HostEnv, HostOs, Setting, default_install_dir_for, find_with};
use tinytex::test_support::exit_status;
use tinytex::{CommandSpec, Config, Distribution, Exec, Kind, Prefer};

const WINDOWS: bool = cfg!(windows);

fn tlmgr_name() -> &'static str {
    if WINDOWS { "tlmgr.bat" } else { "tlmgr" }
}

#[cfg(unix)]
fn make_executable(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
}
#[cfg(not(unix))]
fn make_executable(_p: &Path) {}

/// `<root>/bin/<arch>/tlmgr`, returning the bin directory.
fn fake_install(root: &Path) -> PathBuf {
    let bin = root.join("bin").join("x86_64-linux");
    std::fs::create_dir_all(&bin).unwrap();
    let t = bin.join(tlmgr_name());
    std::fs::write(&t, "#!/bin/sh\n").unwrap();
    make_executable(&t);
    bin
}

fn cfg_dir(dir: &Path) -> Config {
    let mut c = Config::default();
    c.install_dir = Some(dir.to_path_buf());
    c
}

// ---- is_tinytex ----

#[test]
fn is_tinytex_by_directory_name() {
    let tmp = TempDir::new().unwrap();
    for (name, expect) in [
        ("TinyTeX", true),
        (".TinyTeX", true),
        ("tinytex", true),
        ("texlive", false),
        ("MyTinyTeX2", false),
    ] {
        let root = tmp.path().join(name);
        let bin = fake_install(&root);
        let d = Distribution::from_bin_dir(bin);
        assert_eq!(d.is_tinytex(), expect, "{name}");
        assert_eq!(d.kind == Kind::TinyTeX, expect, "{name} kind");
    }
}

#[test]
fn is_tinytex_by_marker_file() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("texlive");
    let d = Distribution::from_bin_dir(fake_install(&root));
    assert!(!d.is_tinytex());
    std::fs::write(root.join(".tinytex"), "").unwrap();
    assert!(d.is_tinytex());
}

#[test]
fn is_tinytex_by_fmtutil_cnf_mentioning_tinytex() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("texlive");
    let d = Distribution::from_bin_dir(fake_install(&root));
    let web2c = root.join("texmf-dist").join("web2c");
    std::fs::create_dir_all(&web2c).unwrap();
    std::fs::write(
        web2c.join("fmtutil.cnf"),
        "# /home/u/.TinyTeX/texmf-var\npdftex pdftex language.def\n",
    )
    .unwrap();
    assert!(d.is_tinytex());
    std::fs::write(web2c.join("fmtutil.cnf"), "pdftex pdftex language.def\n").unwrap();
    assert!(!d.is_tinytex());
}

#[test]
fn installed_version_reads_the_version_file() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("TinyTeX");
    let d = Distribution::from_bin_dir(fake_install(&root));
    assert_eq!(d.installed_version(), None);
    std::fs::write(root.join("version"), "v2026.01\n").unwrap();
    assert_eq!(d.installed_version().as_deref(), Some("v2026.01"));
}

// ---- default_install_dir ----

fn host(os: HostOs) -> HostEnv {
    HostEnv {
        os,
        home: Some(PathBuf::from("/home/u")),
        appdata: None,
        program_data: Some("C:\\ProgramData".into()),
    }
}

#[test]
fn default_install_dir_per_platform() {
    let c = Config::default();
    assert_eq!(
        default_install_dir_for(&c, &host(HostOs::Linux)),
        Some(PathBuf::from("/home/u/.TinyTeX"))
    );
    assert_eq!(
        default_install_dir_for(&c, &host(HostOs::MacOs)),
        Some(PathBuf::from("/home/u/Library/TinyTeX"))
    );
}

#[test]
fn default_install_dir_honors_config_install_dir() {
    let c = cfg_dir(Path::new("/elsewhere/TT"));
    for os in [HostOs::Linux, HostOs::MacOs, HostOs::Windows] {
        assert_eq!(
            default_install_dir_for(&c, &host(os)),
            Some(PathBuf::from("/elsewhere/TT"))
        );
    }
}

#[test]
fn windows_uses_appdata_unless_it_is_not_plain_ascii() {
    let c = Config::default();
    let mut h = host(HostOs::Windows);
    h.appdata = Some("C:\\Users\\bob\\AppData\\Roaming".into());
    assert_eq!(
        default_install_dir_for(&c, &h),
        Some(Path::new("C:\\Users\\bob\\AppData\\Roaming").join("TinyTeX"))
    );
    // Non-ASCII, and a space, both fall back to ProgramData.
    for bad in [
        "C:\\Users\\José\\AppData\\Roaming",
        "C:\\Users\\Bob Smith\\AppData\\Roaming",
    ] {
        h.appdata = Some(bad.into());
        assert_eq!(
            default_install_dir_for(&c, &h),
            Some(Path::new("C:\\ProgramData").join("TinyTeX")),
            "{bad}"
        );
    }
    h.appdata = None;
    assert_eq!(
        default_install_dir_for(&c, &h),
        Some(Path::new("C:\\ProgramData").join("TinyTeX"))
    );
    h.program_data = None;
    assert_eq!(default_install_dir_for(&c, &h), None);
}

// ---- find ----

#[test]
fn find_tinytex_is_filesystem_only_and_locates_the_bin_dir() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("TinyTeX");
    let bin = fake_install(&root);
    std::fs::create_dir_all(root.join("tlpkg")).unwrap();
    let d = tinytex::detect::find_tinytex(&cfg_dir(&root))
        .unwrap()
        .expect("found");
    assert_eq!(d.bin_dir, bin);
    assert_eq!(d.tlmgr, bin.join(tlmgr_name()));
    assert_eq!(d.root.as_deref(), Some(root.as_path()));
    assert_eq!(d.kind, Kind::TinyTeX);
    // An explicit directory with no tlmgr is an error, not "no distribution".
    let nothing = tmp.path().join("nothing");
    let e = tinytex::detect::find_tinytex(&cfg_dir(&nothing)).unwrap_err();
    assert_invalid_install_dir(&e, &nothing);
    // With no explicit directory and none in the default place, nothing.
    let mut h = host(HostOs::Linux);
    h.home = Some(tmp.path().join("home"));
    assert!(
        tinytex::detect::find_tinytex_for(&Config::default(), &h)
            .unwrap()
            .is_none()
    );
}

#[test]
fn find_with_prefer_tinytex_takes_the_tinytex_dir_then_path() {
    let tmp = TempDir::new().unwrap();
    let tt = tmp.path().join("TinyTeX");
    let tt_bin = fake_install(&tt);
    let sys = tmp.path().join("sys");
    let sys_bin = fake_install(&sys);
    let path = std::env::join_paths([&sys_bin]).unwrap();
    // The home `/home/u` holds no TinyTeX.
    let h = host(HostOs::Linux);

    let mut c = cfg_dir(&tt);
    c.prefer = Prefer::TinyTeX;
    assert_eq!(
        find_with(&c, &h, Some(&path), &[])
            .unwrap()
            .unwrap()
            .bin_dir,
        tt_bin
    );

    // No TinyTeX in the default place: falls back to tlmgr on PATH, a plain
    // TeX Live.
    let d = find_with(&Config::default(), &h, Some(&path), &[])
        .unwrap()
        .unwrap();
    assert_eq!(d.bin_dir, sys_bin);
    assert_eq!(d.kind, Kind::TexLive);
}

// ---- explicit but invalid settings ----

fn assert_invalid_install_dir(e: &DetectError, dir: &Path) {
    match e {
        DetectError::InvalidSetting { setting, path, .. } => {
            assert_eq!(*setting, Setting::InstallDir);
            assert_eq!(path, dir);
        }
        other => panic!("expected InvalidSetting, got {other:?}"),
    }
    let text = e.to_string();
    assert!(text.contains("TINYTEX_DIR"), "{text}");
    assert!(text.contains(&dir.display().to_string()), "{text}");
}

#[test]
fn an_explicit_install_dir_without_tlmgr_is_an_error_not_a_path_fallback() {
    let tmp = TempDir::new().unwrap();
    let sys_bin = fake_install(&tmp.path().join("sys"));
    let path = std::env::join_paths([&sys_bin]).unwrap();
    // Missing, empty, and holding a `bin` with no tlmgr: all three, from
    // `TINYTEX_DIR` and set by code, under both preferences.
    let missing = tmp.path().join("missing");
    let empty = tmp.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let no_tlmgr = tmp.path().join("no-tlmgr");
    std::fs::create_dir_all(no_tlmgr.join("bin").join("x86_64-linux")).unwrap();
    for dir in [&missing, &empty, &no_tlmgr] {
        let from_env = Config::from_env_with(|n| (n == "TINYTEX_DIR").then(|| dir.into()));
        for mut c in [from_env, cfg_dir(dir)] {
            for prefer in [Prefer::TinyTeX, Prefer::System] {
                c.prefer = prefer;
                let e = find_with(&c, &host(HostOs::Linux), Some(&path), &[]).unwrap_err();
                assert_invalid_install_dir(&e, dir);
            }
        }
    }
}

#[test]
fn an_empty_tinytex_dir_is_unset() {
    let c = Config::from_env_with(|n| (n == "TINYTEX_DIR").then(OsString::new));
    assert_eq!(c.install_dir, None);
    let tmp = TempDir::new().unwrap();
    let sys_bin = fake_install(&tmp.path().join("sys"));
    let path = std::env::join_paths([&sys_bin]).unwrap();
    let d = find_with(&c, &host(HostOs::Linux), Some(&path), &[])
        .unwrap()
        .unwrap();
    assert_eq!(d.bin_dir, sys_bin);
}

#[test]
fn a_tlmgr_path_that_is_missing_or_not_executable_is_an_error() {
    let tmp = TempDir::new().unwrap();
    let sys_bin = fake_install(&tmp.path().join("sys"));
    let path = std::env::join_paths([&sys_bin]).unwrap();
    let plain = tmp.path().join("plain").join(tlmgr_name());
    std::fs::create_dir_all(plain.parent().unwrap()).unwrap();
    std::fs::write(&plain, "").unwrap();
    let mut cases = vec![tmp.path().join("missing").join(tlmgr_name())];
    // Only unix has an execute bit to leave off.
    if cfg!(unix) {
        cases.push(plain);
    }
    for t in cases {
        let mut c = Config::default();
        c.tlmgr_path = Some(t.clone());
        let e = find_with(&c, &host(HostOs::Linux), Some(&path), &[]).unwrap_err();
        match &e {
            DetectError::InvalidSetting { setting, path, .. } => {
                assert_eq!(*setting, Setting::TlmgrPath);
                assert_eq!(path, &t);
            }
            other => panic!("expected InvalidSetting, got {other:?}"),
        }
        let text = e.to_string();
        assert!(text.contains("tlmgr"), "{text}");
        assert!(text.contains(&t.display().to_string()), "{text}");
    }
}

/// `chmod 000` stops nothing for uid 0, so the test skips there.
#[cfg(unix)]
fn running_as_root() -> bool {
    std::process::Command::new("id")
        .arg("-u")
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
}

#[cfg(unix)]
#[test]
fn an_unreadable_install_directory_is_reported_with_its_path() {
    use std::os::unix::fs::PermissionsExt;
    if running_as_root() {
        eprintln!("skipped: running as root");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let tt = home.join(".TinyTeX");
    fake_install(&tt);
    let bin = tt.join("bin");
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o000)).unwrap();
    let mut h = host(HostOs::Linux);
    h.home = Some(home);
    let sys_bin = fake_install(&tmp.path().join("sys"));
    let path = std::env::join_paths([&sys_bin]).unwrap();
    // The default place and an explicit one alike.
    let results = [
        find_with(&Config::default(), &h, Some(&path), &[]),
        find_with(&cfg_dir(&tt), &h, Some(&path), &[]),
    ];
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    for r in results {
        let e = r.unwrap_err();
        match &e {
            DetectError::Unreadable { path, .. } => assert_eq!(path, &bin),
            other => panic!("expected Unreadable, got {other:?}"),
        }
        let text = e.to_string();
        assert!(text.contains(&bin.display().to_string()), "{text}");
        assert!(!text.contains("no TeX installation found"), "{text}");
    }
}

#[test]
fn find_with_prefer_system_takes_path_first() {
    let tmp = TempDir::new().unwrap();
    let tt = tmp.path().join("TinyTeX");
    let _ = fake_install(&tt);
    let sys = tmp.path().join("sys");
    let sys_bin = fake_install(&sys);
    let path = std::env::join_paths([&sys_bin]).unwrap();
    let mut c = cfg_dir(&tt);
    c.prefer = Prefer::System;
    let d = find_with(&c, &host(HostOs::Linux), Some(&path), &[])
        .unwrap()
        .unwrap();
    assert_eq!(d.bin_dir, sys_bin);
    // With nothing on PATH it still falls back to the TinyTeX directory.
    let d = find_with(&c, &host(HostOs::Linux), None, &[])
        .unwrap()
        .unwrap();
    assert_eq!(d.root.as_deref(), Some(tt.as_path()));
}

#[test]
fn find_with_checks_extra_directories_after_path() {
    let tmp = TempDir::new().unwrap();
    let texbin = tmp.path().join("texbin");
    std::fs::create_dir_all(&texbin).unwrap();
    let t = texbin.join(tlmgr_name());
    std::fs::write(&t, "").unwrap();
    make_executable(&t);
    let d = find_with(
        &Config::default(),
        &host(HostOs::MacOs),
        None,
        std::slice::from_ref(&texbin),
    )
    .unwrap()
    .unwrap();
    assert_eq!(d.bin_dir, texbin);
    assert_eq!(d.root, None, "a system texbin has no discoverable root");
}

// ---- tex_live_year ----

struct Fake {
    calls: Mutex<Vec<CommandSpec>>,
    reply: io::Result<(i32, &'static str)>,
}

impl Exec for Fake {
    fn run(&self, cmd: &CommandSpec) -> io::Result<Output> {
        self.calls.lock().unwrap().push(cmd.clone());
        match &self.reply {
            Ok((code, text)) => Ok(Output {
                status: exit_status(*code),
                stdout: text.as_bytes().to_vec(),
                stderr: Vec::new(),
            }),
            Err(e) => Err(io::Error::new(e.kind(), "boom")),
        }
    }
}

fn year_of(reply: io::Result<(i32, &'static str)>) -> (Option<u32>, Vec<CommandSpec>) {
    let tmp = TempDir::new().unwrap();
    let d = Distribution::from_bin_dir(fake_install(&tmp.path().join("TinyTeX")));
    let f = Fake {
        calls: Mutex::new(Vec::new()),
        reply,
    };
    let y = d.tex_live_year(&f);
    (y, f.calls.into_inner().unwrap())
}

#[test]
fn tex_live_year_parses_the_version_line_through_exec() {
    let text = "tlmgr revision 76773 (2025-11-06 20:43:29 +0100)\ntlmgr using installation: /x\nTeX Live (https://tug.org/texlive) version 2025\n";
    let (y, calls) = year_of(Ok((0, text)));
    assert_eq!(y, Some(2025));
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].args, [OsString::from("--version")]);
    assert!(
        calls[0]
            .program
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("tlmgr")
    );
    assert!(!calls[0].changes_installation);
    assert_eq!(
        year_of(Ok((0, "TeX Live (https://tug.org/texlive) version 2025"))).0,
        Some(2025)
    );
}

#[test]
fn tex_live_year_is_none_for_empty_garbled_or_failing_output() {
    assert_eq!(year_of(Ok((0, ""))).0, None);
    assert_eq!(year_of(Ok((0, "TeX Live version soon"))).0, None);
    assert_eq!(
        year_of(Ok((1, "TeX Live (https://tug.org/texlive) version 2025"))).0,
        None
    );
    assert_eq!(year_of(Err(io::Error::other("x"))).0, None);
}

#[test]
fn parse_tl_version_reads_year_and_date() {
    let text = "tlmgr revision 76773 (2025-11-06 20:43:29 +0100)\nTeX Live (https://tug.org/texlive) version 2025\n";
    let v = tinytex::detect::parse_tl_version(text).unwrap();
    assert_eq!((v.year, v.date.as_str()), (2025, "2025-11-06"));
    let v = tinytex::detect::parse_tl_version("TeX Live (https://tug.org/texlive) version 2023")
        .unwrap();
    assert_eq!((v.year, v.date.as_str()), (2023, ""));
}

// ---- is_writable ----

/// `fake_install` plus `tlpkg`, returning the root.
fn tree_with_tlpkg(root: &Path) -> PathBuf {
    fake_install(root);
    std::fs::create_dir_all(root.join("tlpkg")).unwrap();
    root.to_path_buf()
}

#[test]
fn is_writable_probes_tlpkg_for_any_tex_live_tree() {
    let tmp = TempDir::new().unwrap();
    // A TinyTeX and a system TeX Live alike: the same check as the
    // pre-flight before an install, so the two cannot disagree.
    for name in ["TinyTeX", "texlive"] {
        let root = tree_with_tlpkg(&tmp.path().join(name));
        let d = Distribution::from_bin_dir(root.join("bin").join("x86_64-linux"));
        let probed = RefCell::new(Vec::new());
        let yes = |p: &Path| {
            probed.borrow_mut().push(p.to_path_buf());
            true
        };
        assert!(d.is_writable_with(&yes), "{name}");
        assert_eq!(probed.borrow().as_slice(), [root.join("tlpkg")], "{name}");
        assert!(!d.is_writable_with(&|_| false), "{name}");
    }
    // No `tlpkg`: not writable, and nothing is probed.
    let bare = Distribution::from_bin_dir(fake_install(&tmp.path().join("bare")));
    assert!(!bare.is_writable_with(&|_| panic!("probed a missing tlpkg")));
}

#[test]
fn is_writable_real_probe_creates_a_file_in_tlpkg() {
    let tmp = TempDir::new().unwrap();
    let root = tree_with_tlpkg(&tmp.path().join("TinyTeX"));
    let d = Distribution::from_bin_dir(root.join("bin").join("x86_64-linux"));
    assert!(d.is_writable());
    let left: Vec<_> = std::fs::read_dir(root.join("tlpkg")).unwrap().collect();
    assert!(left.is_empty(), "the probe file is removed: {left:?}");
}

/// The case the old proxy got wrong: a writable `tlmgr` script in a tree
/// whose `tlpkg` is read-only.
#[cfg(unix)]
#[test]
fn is_writable_is_false_for_a_read_only_tlpkg_with_a_writable_tlmgr() {
    use std::os::unix::fs::PermissionsExt;
    if running_as_root() {
        eprintln!("skipped: running as root");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let root = tree_with_tlpkg(&tmp.path().join("TinyTeX"));
    let d = Distribution::from_bin_dir(root.join("bin").join("x86_64-linux"));
    let tlpkg = root.join("tlpkg");
    std::fs::set_permissions(&tlpkg, std::fs::Permissions::from_mode(0o555)).unwrap();
    let writable = d.is_writable();
    std::fs::set_permissions(&tlpkg, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        std::fs::OpenOptions::new()
            .write(true)
            .open(&d.tlmgr)
            .is_ok(),
        "the tlmgr script itself is writable"
    );
    assert!(!writable);
}
