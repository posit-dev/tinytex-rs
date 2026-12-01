//! Cleanup and log retention, the stale files, output placement.

use std::io;

use tinytex::test_support::{Reply, move_file_with};
use tinytex::{AUX_EXTENSIONS, Clean, CompileError, CompileRequest, KeepLog, aux_files};

use super::compile_support::*;
use super::tlmgr_model::model;

const WARN_LOG: &str =
    "This is pdfTeX\nLaTeX Warning: Reference `a' on page 1 undefined on input line 3.\n";
const ERR_LOG: &str = "This is pdfTeX\n! Undefined control sequence.\nl.3 \\foo\n\n";

fn build(files: &[(&str, &str)]) -> Reply {
    ok_with(CLEAN_LOG, files)
}

fn failing() -> Reply {
    Reply::code(1)
        .creates("doc.log", ERR_LOG)
        .creates("doc.aux", "a")
        .creates("doc.toc", "t")
}

fn req(clean: Clean, keep: KeepLog) -> CompileRequest {
    CompileRequest::new().clean(clean).keep_log(keep)
}

fn engine(reply: Reply) -> tinytex::test_support::FakeTex {
    let x = tex(&model(&[], &[], &[]));
    x.on("pdflatex", &[], vec![reply]);
    x
}

// ---------- the extension list ----------

#[test]
fn the_extension_list_is_the_union_of_both_upstreams() {
    assert_eq!(AUX_EXTENSIONS.len(), 21);
    for ext in [
        "log", "idx", "aux", "bcf", "blg", "bbl", "fls", "out", "lof", "lot", "toc", "nav", "snm",
        "vrb", "ilg", "ind", "xwm", "brf", "run.xml",
    ] {
        assert!(AUX_EXTENSIONS.contains(&ext), "{ext}");
    }
    assert!(AUX_EXTENSIONS.contains(&"preview.aux"));
    assert!(AUX_EXTENSIONS.contains(&"missfont.log"));
    let files = aux_files("doc");
    assert_eq!(files.len(), 21);
    assert!(files.contains(&"doc.run.xml".into()));
    assert!(files.contains(&"preview.aux".into()));
    assert!(files.contains(&"missfont.log".into()));
}

// ---------- Clean ----------

#[test]
fn always_removes_the_files_the_run_created_after_a_success() {
    let d = doc();
    let x = engine(build(&[("doc.aux", "a"), ("doc.toc", "t")]));
    let c = run("co-always", &d, &req(Clean::Always, KeepLog::Never), &x).unwrap();
    assert!(!d.exists("doc.aux") && !d.exists("doc.toc") && !d.exists("doc.log"));
    assert!(d.exists("doc.pdf"));
    assert_eq!(c.log, None);
}

#[test]
fn always_cleans_after_a_failure_and_keeps_the_log_for_on_warnings() {
    let d = doc();
    let x = engine(failing());
    let err = run(
        "co-always-fail",
        &d,
        &req(Clean::Always, KeepLog::OnWarnings),
        &x,
    )
    .unwrap_err();
    assert!(!d.exists("doc.aux") && !d.exists("doc.toc"));
    assert!(d.exists("doc.log"));
    match err {
        CompileError::Latex { log, .. } => assert_eq!(log, Some(d.path("doc.log"))),
        other => panic!("{other:?}"),
    }
}

#[test]
fn on_success_cleans_a_success_and_leaves_a_failure_alone() {
    let d = doc();
    let x = engine(build(&[("doc.aux", "a")]));
    run(
        "co-os-ok",
        &d,
        &req(Clean::OnSuccess, KeepLog::OnFailure),
        &x,
    )
    .unwrap();
    assert!(
        !d.exists("doc.aux") && !d.exists("doc.log"),
        "Quarto 1 parity"
    );

    let d = doc();
    let x = engine(failing());
    run(
        "co-os-fail",
        &d,
        &req(Clean::OnSuccess, KeepLog::OnFailure),
        &x,
    )
    .unwrap_err();
    assert!(d.exists("doc.aux") && d.exists("doc.toc") && d.exists("doc.log"));
}

#[test]
fn never_removes_nothing_whatever_keep_log_says() {
    let d = doc();
    let x = engine(build(&[("doc.aux", "a")]));
    let c = run("co-never", &d, &req(Clean::Never, KeepLog::Never), &x).unwrap();
    assert!(d.exists("doc.aux") && d.exists("doc.log"));
    assert_eq!(c.log, Some(d.path("doc.log")));
}

#[test]
fn keep_log_decides_whether_the_log_is_exempt() {
    // (keep, outcome is a failure, log text, log survives)
    let cases = [
        (KeepLog::OnWarnings, false, CLEAN_LOG, false),
        (KeepLog::OnWarnings, false, WARN_LOG, true),
        (KeepLog::OnWarnings, true, ERR_LOG, true),
        (KeepLog::OnFailure, false, WARN_LOG, false),
        (KeepLog::OnFailure, true, ERR_LOG, true),
        (KeepLog::Always, false, CLEAN_LOG, true),
        (KeepLog::Always, true, ERR_LOG, true),
        (KeepLog::Never, false, WARN_LOG, false),
        (KeepLog::Never, true, ERR_LOG, false),
    ];
    for (i, (keep, fail, log, survives)) in cases.into_iter().enumerate() {
        let d = doc();
        let reply = if fail {
            Reply::code(1).creates("doc.log", log)
        } else {
            ok(log)
        };
        let x = engine(reply);
        let result = run(&format!("co-keep-{i}"), &d, &req(Clean::Always, keep), &x);
        assert_eq!(d.exists("doc.log"), survives, "{keep:?} fail={fail}");
        match result {
            Ok(c) => assert_eq!(c.log.is_some(), survives, "{keep:?}"),
            Err(CompileError::Latex { log, .. }) => {
                assert_eq!(
                    log.is_some(),
                    survives,
                    "{keep:?}: the error names no deleted log"
                )
            }
            Err(other) => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_cancelled_run_cleans_like_a_failed_one() {
    let cancelled = || {
        Reply::code(1)
            .creates("doc.log", "partial")
            .creates("doc.aux", "a")
            .fails(io::ErrorKind::Interrupted)
            .interrupts()
    };
    let d = doc();
    let x = engine(cancelled());
    let err = run(
        "co-cancel-always",
        &d,
        &req(Clean::Always, KeepLog::OnWarnings),
        &x,
    )
    .unwrap_err();
    assert!(matches!(err, CompileError::Cancelled), "{err:?}");
    assert!(!d.exists("doc.aux"));
    assert!(
        d.exists("doc.log"),
        "a failure keeps the log for OnWarnings"
    );

    let d = doc();
    let x = engine(cancelled());
    run(
        "co-cancel-os",
        &d,
        &req(Clean::OnSuccess, KeepLog::OnWarnings),
        &x,
    )
    .unwrap_err();
    assert!(d.exists("doc.aux"));
}

#[test]
fn a_file_that_existed_before_the_run_is_never_removed() {
    let d = doc();
    d.write("doc.toc", "mine");
    d.write("preview.aux", "mine");
    let x = engine(build(&[("doc.aux", "a"), ("doc.toc", "rebuilt")]));
    run("co-pre", &d, &req(Clean::Always, KeepLog::Never), &x).unwrap();
    assert!(d.exists("doc.toc") && d.exists("preview.aux"));
    assert!(!d.exists("doc.aux"));
}

#[test]
fn only_listed_files_are_removed() {
    let d = doc();
    let x = engine(build(&[
        ("doc.aux", "a"),
        ("doc.other", "o"),
        ("figure.png", "p"),
    ]));
    run("co-listed", &d, &req(Clean::Always, KeepLog::Never), &x).unwrap();
    assert!(d.exists("doc.other") && d.exists("figure.png"));
}

#[test]
fn a_run_created_missfont_log_is_cleaned() {
    let d = doc();
    let x = engine(build(&[("missfont.log", "mktexpk")]));
    run("co-missfont", &d, &req(Clean::Always, KeepLog::Never), &x).unwrap();
    assert!(!d.exists("missfont.log"));
}

#[test]
fn an_invalid_request_deletes_nothing() {
    let d = doc();
    d.write("doc.log", "old");
    d.write("doc.pdf", "old");
    let x = engine(build(&[]));
    let bad = CompileRequest::new()
        .driver(tinytex::Driver::Latexmk)
        .runs(2, 5);
    run("co-invalid", &d, &bad, &x).unwrap_err();
    assert!(d.exists("doc.log") && d.exists("doc.pdf"));
}

// ---------- stale files ----------

#[test]
fn the_stale_log_and_output_are_removed_before_the_first_run() {
    let d = doc();
    d.write("doc.log", "old log");
    d.write("doc.pdf", "old pdf");
    // An engine that exits 0 and writes nothing must fail, not pass on the
    // previous build's file.
    let x = engine(Reply::ok());
    let err = run("co-stale", &d, &CompileRequest::new(), &x).unwrap_err();
    assert!(matches!(err, CompileError::NoOutput), "{err:?}");
    assert!(!d.exists("doc.pdf") && !d.exists("doc.log"));
}

#[test]
fn the_stale_output_in_output_dir_is_removed() {
    let d = doc();
    std::fs::create_dir(d.path("out")).unwrap();
    d.write("out/doc.pdf", "old");
    d.write("out/doc.log", "old");
    let x = engine(Reply::ok());
    let err = run(
        "co-stale-out",
        &d,
        &CompileRequest::new().output_dir("out".into()),
        &x,
    )
    .unwrap_err();
    assert!(matches!(err, CompileError::NoOutput), "{err:?}");
    assert!(!d.exists("out/doc.pdf"));
}

// ---------- output placement ----------

#[test]
fn output_dir_is_created_relative_to_the_tex_directory_and_passed_on() {
    let d = doc();
    let x = engine(
        Reply::ok()
            .creates("build/doc.log", CLEAN_LOG)
            .creates("build/doc.pdf", "%PDF"),
    );
    let req = CompileRequest::new()
        .output_dir("build".into())
        .clean(Clean::Never);
    let c = run("op-dir", &d, &req, &x).unwrap();
    assert!(d.path("build").is_dir());
    assert!(engine_lines(&x)[0].contains("-output-directory=build"));
    assert_eq!(c.pdf, d.path("build/doc.pdf"));
    assert_eq!(c.log, Some(d.path("build/doc.log")));
    assert_eq!(c.output_kind, tinytex::Output::Pdf);
}

#[test]
fn pdf_file_renames_the_output() {
    let d = doc();
    let x = engine(build(&[]));
    let req = CompileRequest::new().pdf_file("final.pdf".into());
    let c = run("op-rename", &d, &req, &x).unwrap();
    assert_eq!(c.pdf, d.path("final.pdf"));
    assert!(d.exists("final.pdf") && !d.exists("doc.pdf"));
    assert_eq!(
        std::fs::read_to_string(d.path("final.pdf")).unwrap(),
        "%PDF-1.5"
    );
}

#[test]
fn pdf_file_replaces_an_existing_file() {
    let d = doc();
    d.write("final.pdf", "previous build");
    let x = engine(build(&[]));
    let req = CompileRequest::new().pdf_file("final.pdf".into());
    run("op-replace", &d, &req, &x).unwrap();
    assert_eq!(
        std::fs::read_to_string(d.path("final.pdf")).unwrap(),
        "%PDF-1.5"
    );
}

#[test]
fn a_failing_rename_falls_back_to_copy_and_remove() {
    let d = doc();
    d.write("from.pdf", "bytes");
    let fail =
        |_: &std::path::Path, _: &std::path::Path| Err(io::Error::other("cross-device link"));
    move_file_with(&d.path("from.pdf"), &d.path("to.pdf"), &fail).unwrap();
    assert_eq!(std::fs::read_to_string(d.path("to.pdf")).unwrap(), "bytes");
    assert!(!d.exists("from.pdf"));

    // A source that cannot be copied is an error, and nothing is removed.
    let e = move_file_with(&d.path("missing.pdf"), &d.path("x.pdf"), &fail).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::NotFound);
}

/// The fallback replaces an existing output by a rename of a finished copy,
/// never by rewriting it in place, so a viewer reading the old PDF never sees
/// a truncated one: the old file (its inode) is left whole, and no temporary
/// file is left behind.
#[cfg(unix)]
#[test]
fn the_copy_fallback_replaces_the_target_whole() {
    use std::os::unix::fs::MetadataExt;
    let d = doc();
    d.write("from.pdf", "new bytes");
    d.write("to.pdf", "old bytes");
    let old = std::fs::File::open(d.path("to.pdf")).unwrap();
    let old_inode = old.metadata().unwrap().ino();
    let fail_cross_device = |from: &std::path::Path, to: &std::path::Path| {
        if from == d.path("from.pdf") {
            Err(io::Error::other("cross-device link"))
        } else {
            std::fs::rename(from, to)
        }
    };
    move_file_with(&d.path("from.pdf"), &d.path("to.pdf"), &fail_cross_device).unwrap();
    assert_eq!(
        std::fs::read_to_string(d.path("to.pdf")).unwrap(),
        "new bytes"
    );
    assert_ne!(
        std::fs::metadata(d.path("to.pdf")).unwrap().ino(),
        old_inode,
        "replaced by a rename"
    );
    assert_eq!(
        std::io::read_to_string(old).unwrap(),
        "old bytes",
        "the old file is intact for a reader that has it open"
    );
    let mut names: Vec<String> = std::fs::read_dir(d.dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["doc.tex", "to.pdf"]);
}

// ---------- a stem that is not UTF-8 ----------

/// A file name in Latin-1, `résumé`, which is not valid UTF-8. Such names
/// exist only where the filesystem allows them (Linux; macOS's APFS refuses
/// them), but the names the compile derives are tested in memory on any unix.
#[cfg(unix)]
fn latin1_stem() -> &'static std::ffi::OsStr {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::OsStr::from_bytes(b"r\xe9sum\xe9")
}

#[cfg(unix)]
fn with_ext(stem: &std::ffi::OsStr, ext: &str) -> std::ffi::OsString {
    let mut name = stem.to_os_string();
    name.push(".");
    name.push(ext);
    name
}

#[cfg(unix)]
#[test]
fn the_names_derived_from_a_stem_that_is_not_utf8_keep_its_bytes() {
    let stem = latin1_stem();
    let tex = std::path::Path::new("/docs").join(with_ext(stem, "tex"));
    for ext in ["log", "pdf", "aux", "bcf", "idx"] {
        assert_eq!(
            tinytex::test_support::output_name(&tex, ext),
            with_ext(stem, ext),
            "{ext}"
        );
    }
    let files = aux_files(stem);
    assert_eq!(files[0], with_ext(stem, AUX_EXTENSIONS[0]));
    assert!(files.contains(&with_ext(stem, "run.xml")));
    assert!(files.contains(&"missfont.log".into()));
}

/// The whole compile, on a filesystem that holds such a name.
#[cfg(target_os = "linux")]
#[test]
fn a_document_whose_name_is_not_utf8_compiles_and_cleans_up() {
    let stem = latin1_stem();
    let d = doc();
    let source = d.dir.path().join(with_ext(stem, "tex"));
    std::fs::rename(&d.tex, &source).unwrap();
    let x = tex(&model(&[], &[], &[]));
    x.on(
        "pdflatex",
        &[],
        vec![
            Reply::ok()
                .creates(with_ext(stem, "log"), CLEAN_LOG)
                .creates(with_ext(stem, "aux"), "\\relax\n")
                .creates(with_ext(stem, "pdf"), "%PDF-1.5"),
        ],
    );
    let compiled = super::compile_support::compiler("non-utf8")
        .compile(&source, &CompileRequest::new(), &x, &tinytex::NullObserver)
        .unwrap();
    assert_eq!(compiled.pdf, d.dir.path().join(with_ext(stem, "pdf")));
    assert!(compiled.pdf.exists());
    assert!(
        !d.dir.path().join(with_ext(stem, "aux")).exists(),
        "the cleanup found the .aux"
    );
}
