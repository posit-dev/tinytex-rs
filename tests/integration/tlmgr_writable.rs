//! The writability pre-flight before an install (robustness plan, Phase 4):
//! a real create-and-remove probe under `<root>/tlpkg`, as tlmgr's own
//! `dir_writable` does, so a read-only tree fails before any `tlmgr` call
//! that would change it, and before the `search --global` that writes
//! `tlpkg/texlive.tlpdb.main.*`.

use std::path::{Path, PathBuf};

use tempfile::TempDir;
use tinytex::detect::dir_writable;
use tinytex::{Config, Distribution, NullObserver, Tlmgr};

use super::tlmgr_model::{fake, model};

fn pkgs(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| (*s).to_owned()).collect()
}

/// A real tree `<tmp>/TinyTeX` with `bin/x86_64-linux/tlmgr` and, when
/// asked, `tlpkg`.
fn tree(with_tlpkg: bool) -> (TempDir, PathBuf) {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("TinyTeX");
    let bin = root.join("bin").join("x86_64-linux");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("tlmgr"), "").unwrap();
    if with_tlpkg {
        std::fs::create_dir_all(root.join("tlpkg")).unwrap();
    }
    (tmp, root)
}

fn dist_at(root: &Path) -> Distribution {
    Distribution::from_bin_dir(root.join("bin").join("x86_64-linux"))
}

#[test]
fn dir_writable_creates_and_removes_a_real_file() {
    let tmp = TempDir::new().unwrap();
    assert!(dir_writable(tmp.path()));
    let left: Vec<_> = std::fs::read_dir(tmp.path()).unwrap().collect();
    assert!(left.is_empty(), "the probe file is removed: {left:?}");
    assert!(!dir_writable(&tmp.path().join("missing")));
    let file = tmp.path().join("file");
    std::fs::write(&file, "").unwrap();
    assert!(!dir_writable(&file), "a file is not a directory");
}

#[test]
fn a_tree_without_tlpkg_is_not_probed() {
    // The root is a guess that found no `tlpkg`; refusing on it would be a
    // false error, and tlmgr's own check still stops a real read-only tree.
    let (_tmp, root) = tree(false);
    let d = dist_at(&root);
    let m = model(&[], &["lipsum"], &[]);
    let x = fake(&m);
    let cfg = Config::default();
    let out = Tlmgr::new(&d, &cfg, &x, &NullObserver)
        .install(&pkgs(&["lipsum"]))
        .unwrap();
    assert_eq!(out.installed, ["lipsum"]);
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::PermissionsExt;

    use tinytex::test_support::Reply;
    use tinytex::{CompileError, CompileRequest, Compiler};
    use tinytex::{InstallCause, TlmgrError};

    use super::super::compile_support::{CLEAN_LOG, doc, fails, missing_sty, ok_with};
    use super::*;

    /// `chmod` stops nothing for uid 0, so these tests skip there.
    fn running_as_root() -> bool {
        std::process::Command::new("id")
            .arg("-u")
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
    }

    /// Makes `dir` read-only until dropped.
    struct ReadOnly(PathBuf);

    impl ReadOnly {
        fn new(dir: &Path) -> Self {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
            Self(dir.to_path_buf())
        }
    }

    impl Drop for ReadOnly {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
    }

    fn assert_not_writable(e: &TlmgrError, tlpkg: &Path) {
        match e {
            TlmgrError::NotWritable { dir } => assert_eq!(dir, tlpkg),
            other => panic!("expected NotWritable, got {other:?}"),
        }
        let text = e.to_string();
        assert!(text.contains(&tlpkg.display().to_string()), "{text}");
    }

    #[test]
    fn dir_writable_is_false_for_a_read_only_directory() {
        if running_as_root() {
            eprintln!("skipped: running as root");
            return;
        }
        let tmp = TempDir::new().unwrap();
        let _ro = ReadOnly::new(tmp.path());
        assert!(!dir_writable(tmp.path()));
    }

    #[test]
    fn an_install_into_a_read_only_tree_stops_before_any_change() {
        if running_as_root() {
            eprintln!("skipped: running as root");
            return;
        }
        let (_tmp, root) = tree(true);
        let tlpkg = root.join("tlpkg");
        let _ro = ReadOnly::new(&tlpkg);
        // A package already present makes `Auto` update first; the
        // pre-flight must stop that update too.
        let m = model(&["present"], &["lipsum"], &[]);
        let x = fake(&m);
        let cfg = Config::default();
        let e = Tlmgr::new(&dist_at(&root), &cfg, &x, &NullObserver)
            .install(&pkgs(&["present", "lipsum"]))
            .unwrap_err();
        assert_not_writable(&e, &tlpkg);
        assert_eq!(x.count("tlmgr install"), 0);
        assert_eq!(x.count("tlmgr update"), 0);
    }

    #[test]
    fn the_pre_flight_is_skipped_for_usermode_and_dry_run() {
        if running_as_root() {
            eprintln!("skipped: running as root");
            return;
        }
        // tlmgr skips its own check for both (`tlmgr.pl` `check_on_writable`),
        // and Getopt::Long takes one or two dashes; `-n` is `--dry-run`.
        let configs: Vec<Config> = vec![
            super::super::tlmgr_model::cfg_with(|c| c.usermode = true),
            super::super::tlmgr_model::cfg_with(|c| c.tlmgr_opts = vec!["--usermode".into()]),
            super::super::tlmgr_model::cfg_with(|c| c.tlmgr_opts = vec!["-user-mode".into()]),
            super::super::tlmgr_model::cfg_with(|c| c.tlmgr_opts = vec!["--dry-run".into()]),
            super::super::tlmgr_model::cfg_with(|c| c.tlmgr_opts = vec!["-n".into()]),
        ];
        for cfg in configs {
            let (_tmp, root) = tree(true);
            let _ro = ReadOnly::new(&root.join("tlpkg"));
            let m = model(&[], &["lipsum"], &[]);
            let x = fake(&m);
            let out = Tlmgr::new(&dist_at(&root), &cfg, &x, &NullObserver)
                .install(&pkgs(&["lipsum"]))
                .unwrap_or_else(|e| panic!("{cfg:?}: {e}"));
            assert_eq!(out.installed, ["lipsum"], "{cfg:?}");
        }
    }

    #[test]
    fn a_texbin_without_a_known_root_is_probed_at_its_canonical_root() {
        if running_as_root() {
            eprintln!("skipped: running as root");
            return;
        }
        // macOS `/Library/TeX/texbin` is a link to `<root>/bin/<arch>`.
        let (tmp, root) = tree(true);
        let texbin = tmp.path().join("texbin");
        std::os::unix::fs::symlink(root.join("bin").join("x86_64-linux"), &texbin).unwrap();
        let d = Distribution::from_bin_dir(texbin);
        assert_eq!(d.root, None);
        let tlpkg = root.join("tlpkg");
        let _ro = ReadOnly::new(&tlpkg);
        let m = model(&[], &["lipsum"], &[]);
        let x = fake(&m);
        let cfg = Config::default();
        let e = Tlmgr::new(&d, &cfg, &x, &NullObserver)
            .install(&pkgs(&["lipsum"]))
            .unwrap_err();
        assert_not_writable(&e, &tlpkg.canonicalize().unwrap());
        assert_eq!(x.count("tlmgr install"), 0);
    }

    fn assert_compile_not_writable(err: CompileError, tlpkg: &Path) {
        match err {
            CompileError::PackageInstall {
                source, problems, ..
            } => {
                assert_not_writable(&source, tlpkg);
                assert_eq!(problems.len(), 1, "{problems:?}");
                assert_eq!(problems[0].cause, InstallCause::NoWritePermission);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_compile_reports_a_read_only_tree_before_it_searches() {
        if running_as_root() {
            eprintln!("skipped: running as root");
            return;
        }
        let (_tmp, root) = tree(true);
        let tlpkg = root.join("tlpkg");
        let _ro = ReadOnly::new(&tlpkg);
        let d = doc();
        let x = fake(&model(&[], &["pgfplots"], &[]));
        x.on("pdflatex", &[], vec![fails(&missing_sty("pgfplots"))]);
        let err = Compiler::new(Some(dist_at(&root)), Config::default())
            .compile(
                &d.tex,
                &CompileRequest::new().auto_install(true),
                &x,
                &NullObserver,
            )
            .unwrap_err();
        assert_compile_not_writable(err, &tlpkg);
        assert_eq!(x.count("tlmgr search"), 0, "the search writes the tree");
        assert_eq!(x.count("tlmgr install"), 0);
        assert_eq!(x.count("pdflatex"), 1, "no rerun");
    }

    #[test]
    fn a_tool_install_reports_a_read_only_tree_before_it_searches() {
        if running_as_root() {
            eprintln!("skipped: running as root");
            return;
        }
        let (_tmp, root) = tree(true);
        let tlpkg = root.join("tlpkg");
        let _ro = ReadOnly::new(&tlpkg);
        let d = doc();
        let x = fake(&model(&[], &["bibtex"], &[]));
        x.reply(
            "pdflatex",
            &[],
            ok_with(
                CLEAN_LOG,
                &[(
                    "doc.aux",
                    "\\citation{a}\n\\bibstyle{plain}\n\\bibdata{refs}\n",
                )],
            ),
        );
        x.reply(
            "bibtex",
            &[],
            Reply::ok().fails(std::io::ErrorKind::NotFound),
        );
        let err = Compiler::new(Some(dist_at(&root)), Config::default())
            .compile(
                &d.tex,
                &CompileRequest::new().auto_install(true),
                &x,
                &NullObserver,
            )
            .unwrap_err();
        assert_compile_not_writable(err, &tlpkg);
        assert_eq!(x.count("tlmgr search"), 0, "the search writes the tree");
        assert_eq!(x.count("tlmgr install"), 0);
    }
}
