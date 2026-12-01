//! The shapes of `CompileError`, cancellation, and `Diagnostics`.

use std::io;

use tinytex::log::{Hint, InstallFailure, SearchTerm};
use tinytex::test_support::Reply;
use tinytex::{CompileError, CompileRequest, Compiler, Config, NullObserver, TlmgrError};

use super::compile_support::*;
use super::tlmgr_model::model;

// ---------- error shapes ----------

#[test]
fn a_latex_error_carries_the_missing_terms_whether_or_not_auto_install_is_on() {
    for (name, auto) in [("er-miss-off", false), ("er-miss-on", true)] {
        let d = doc();
        let x = tex(&model(&[], &[], &[]));
        x.on("pdflatex", &[], vec![fails(&missing_sty("pgfplots"))]);
        // With auto-install on and a search that finds nothing, NoMatch ends it.
        let err = run(name, &d, &CompileRequest::new().auto_install(auto), &x).unwrap_err();
        match (auto, err) {
            (
                false,
                CompileError::Latex {
                    missing,
                    summary,
                    log,
                    exit_code,
                    hints,
                    ..
                },
            ) => {
                assert_eq!(missing, [SearchTerm::File("/pgfplots.sty".into())]);
                assert!(summary.unwrap().contains("pgfplots.sty"));
                assert_eq!(log, Some(d.path("doc.log")));
                assert_eq!(exit_code, Some(1));
                assert!(hints.is_empty());
            }
            (true, CompileError::PackageInstall { reason, .. }) => {
                assert_eq!(reason, InstallFailure::NoMatch);
            }
            (_, other) => panic!("{other:?}"),
        }
    }
}

#[test]
fn hints_and_streams_are_carried() {
    let d = doc();
    let x = tex(&model(&[], &[], &[]));
    x.on(
        "pdflatex",
        &[],
        vec![
            Reply::code(1)
                .creates(
                    "doc.log",
                    "! Missing $ inserted.\n<inserted text> \n                $\n\n",
                )
                .stdout("out")
                .stderr("err"),
        ],
    );
    match run("er-hint", &d, &CompileRequest::new(), &x).unwrap_err() {
        CompileError::Latex {
            hints,
            stdout,
            stderr,
            ..
        } => {
            assert_eq!(hints, [Hint::InlineMath]);
            assert_eq!((stdout.as_str(), stderr.as_str()), ("out", "err"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_failed_install_is_install_failed_with_the_tlmgr_error() {
    // `tlmgr info` itself fails, so `install` returns an error.
    let d = doc();
    let x = tex(&model(&[], &["pgfplots"], &[]));
    x.on("pdflatex", &[], vec![fails(&missing_sty("pgfplots"))]);
    search_answer(&x, "pgfplots.sty", "pgfplots");
    x.reply("tlmgr", &["info"], Reply::code(1).stderr("tlmgr: boom"));
    let err = run(
        "er-instfail",
        &d,
        &CompileRequest::new().auto_install(true),
        &x,
    )
    .unwrap_err();
    match err {
        CompileError::PackageInstall { reason, source, .. } => {
            assert_eq!(reason, InstallFailure::InstallFailed);
            assert!(matches!(source, TlmgrError::Command { .. }), "{source:?}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn no_match_when_the_search_finds_nothing() {
    let d = doc();
    let x = tex(&model(&[], &[], &[]));
    x.on("pdflatex", &[], vec![fails(&missing_sty("nopkg"))]);
    x.reply("tlmgr", &["search"], Reply::ok().stdout(""));
    match run(
        "er-nomatch",
        &d,
        &CompileRequest::new().auto_install(true),
        &x,
    )
    .unwrap_err()
    {
        e @ CompileError::PackageInstall { .. } => {
            let text = e.to_string();
            let CompileError::PackageInstall {
                reason,
                source,
                packages,
                problems,
                ..
            } = e
            else {
                unreachable!()
            };
            assert_eq!(reason, InstallFailure::NoMatch);
            assert!(matches!(source, TlmgrError::Failed { .. }), "{source:?}");
            assert!(packages.is_empty() && problems.is_empty());
            assert_eq!(
                text,
                "package installation failed (no matching package): no package contains the files the log asks for"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn texlive_too_old_is_its_own_reason() {
    let d = doc();
    let x = tex(&model(&[], &["pgfplots"], &[(1, false)]));
    x.on("pdflatex", &[], vec![fails(&missing_sty("pgfplots"))]);
    search_answer(&x, "pgfplots.sty", "pgfplots");
    x.reply(
        "tlmgr",
        &["update"],
        Reply::code(1)
            .stderr("tlmgr: Local TeX Live (2024) is older than remote repository (2025).\n"),
    );
    match run("er-old", &d, &CompileRequest::new().auto_install(true), &x).unwrap_err() {
        CompileError::PackageInstall { reason, source, .. } => {
            assert_eq!(reason, InstallFailure::TexLiveTooOld);
            assert!(matches!(
                source,
                TlmgrError::TexLiveTooOld {
                    local: 2024,
                    remote: 2025
                }
            ));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn no_output_when_the_engine_exits_zero_and_writes_no_file() {
    let d = doc();
    let x = tex(&model(&[], &[], &[]));
    x.on(
        "pdflatex",
        &[],
        vec![Reply::ok().creates("doc.log", "This is pdfTeX\n")],
    );
    let err = run("er-noout", &d, &CompileRequest::new(), &x).unwrap_err();
    assert!(matches!(err, CompileError::NoOutput), "{err:?}");
}

#[test]
fn a_missing_package_eaten_by_a_template_is_recovered_when_auto_install_is_on() {
    // R's PNAS case: exit 0, no output, the log names a missing package.
    let d = doc();
    let x = tex(&model(&[], &["pgfplots"], &[]));
    x.on(
        "pdflatex",
        &[],
        vec![
            Reply::ok().creates("doc.log", missing_sty("pgfplots")),
            ok(CLEAN_LOG),
        ],
    );
    search_answer(&x, "pgfplots.sty", "pgfplots");
    let c = run("er-pnas", &d, &CompileRequest::new().auto_install(true), &x).unwrap();
    assert_eq!(c.runs, 2);
}

#[test]
fn a_missing_engine_is_engine_not_found_or_no_installation() {
    let d = doc();
    let x = tex(&model(&[], &[], &[]));
    x.on(
        "pdflatex",
        &[],
        vec![Reply::ok().fails(io::ErrorKind::NotFound)],
    );
    match run("er-nf", &d, &CompileRequest::new(), &x).unwrap_err() {
        CompileError::EngineNotFound { tool, kind } => {
            assert_eq!(
                (tool.as_str(), kind),
                ("pdflatex", tinytex::ToolKind::Engine)
            )
        }
        other => panic!("{other:?}"),
    }
    let err = Compiler::new(None, Config::default())
        .compile(&d.tex, &CompileRequest::new(), &x, &NullObserver)
        .unwrap_err();
    assert!(matches!(err, CompileError::NoTexInstallation), "{err:?}");
}

#[test]
fn any_other_io_failure_is_io() {
    let d = doc();
    let x = tex(&model(&[], &[], &[]));
    x.on(
        "pdflatex",
        &[],
        vec![Reply::ok().fails(io::ErrorKind::PermissionDenied)],
    );
    let err = run("er-io", &d, &CompileRequest::new(), &x).unwrap_err();
    assert!(matches!(err, CompileError::Io(_)), "{err:?}");
}

// ---------- cancellation ----------

#[test]
fn a_killed_engine_is_cancelled_not_io() {
    let d = doc();
    let x = tex(&model(&[], &[], &[]));
    x.on(
        "pdflatex",
        &[],
        vec![Reply::ok().fails(io::ErrorKind::Other).interrupts()],
    );
    let err = run("ca-kill", &d, &CompileRequest::new(), &x).unwrap_err();
    assert!(matches!(err, CompileError::Cancelled), "{err:?}");
}

#[test]
fn a_failed_run_after_cancellation_is_cancelled_not_latex_or_install() {
    let d = doc();
    let x = tex(&model(&[], &["pgfplots"], &[]));
    x.on(
        "pdflatex",
        &[],
        vec![fails(&missing_sty("pgfplots")).interrupts()],
    );
    search_answer(&x, "pgfplots.sty", "pgfplots");
    let err = run("ca-fail", &d, &CompileRequest::new().auto_install(true), &x).unwrap_err();
    assert!(matches!(err, CompileError::Cancelled), "{err:?}");
    assert_eq!(x.count("tlmgr"), 0);
}

#[test]
fn a_completed_install_followed_by_cancellation_stops_before_the_next_run() {
    let d = doc();
    let x = tex(&model(&[], &["pgfplots"], &[]));
    x.on(
        "pdflatex",
        &[],
        vec![fails(&missing_sty("pgfplots")), ok(CLEAN_LOG)],
    );
    search_answer(&x, "pgfplots.sty", "pgfplots");
    x.reply("tlmgr", &["install"], Reply::ok().interrupts());
    let err = run("ca-inst", &d, &CompileRequest::new().auto_install(true), &x).unwrap_err();
    assert!(matches!(err, CompileError::Cancelled), "{err:?}");
    assert_eq!(x.count("pdflatex"), 1);
}

#[test]
fn a_killed_bibliography_tool_or_indexer_is_cancelled() {
    let d = doc();
    let x = tex(&model(&[], &[], &[]));
    x.on(
        "pdflatex",
        &[],
        vec![ok_with(
            CLEAN_LOG,
            &[("doc.aux", "\\citation{a}\n\\bibdata{r}\n\\bibstyle{p}\n")],
        )],
    );
    x.reply(
        "bibtex",
        &[],
        Reply::ok().fails(io::ErrorKind::Other).interrupts(),
    );
    let err = run("ca-bib", &d, &CompileRequest::new(), &x).unwrap_err();
    assert!(matches!(err, CompileError::Cancelled), "{err:?}");

    let d = doc();
    let x = tex(&model(&[], &[], &[]));
    x.on(
        "pdflatex",
        &[],
        vec![ok_with(CLEAN_LOG, &[("doc.idx", "x")])],
    );
    x.reply("makeindex", &[], Reply::code(1).interrupts());
    let err = run("ca-idx", &d, &CompileRequest::new(), &x).unwrap_err();
    assert!(matches!(err, CompileError::Cancelled), "{err:?}");
}

// ---------- diagnostics ----------

#[test]
fn diagnostics_carry_warnings_and_accessibility() {
    let d = doc();
    let x = tex(&model(&[], &[], &[]));
    let log = "LaTeX Warning: Reference `x' on page 1 undefined on input line 3.\n\nPackage tagpdf Warning: Alternative text for graphic is missing.\n(tagpdf)                Using 'fig.png' instead.\n\nLaTeX DocumentMetadata Warning: The language has not been set in\n";
    x.on("pdflatex", &[], vec![ok(log)]);
    let c = run("di-warn", &d, &CompileRequest::new(), &x).unwrap();
    assert!(
        c.diagnostics
            .warnings
            .iter()
            .any(|w| w.contains("Reference"))
    );
    assert_eq!(c.diagnostics.accessibility.missing_alt_text, ["fig.png"]);
    assert!(c.diagnostics.accessibility.missing_language);
    assert!(!c.diagnostics.max_runs_reached);
    assert_eq!(c.diagnostics.bibliography_failed, None);
}

#[test]
fn a_failed_fmtutil_from_an_install_retry_is_a_notice() {
    let d = doc();
    // install fails once, `update --self` runs, `fmtutil` fails, install works.
    let x = tex(&model(&[], &["pgfplots"], &[(1, false), (0, true)]));
    x.on(
        "pdflatex",
        &[],
        vec![fails(&missing_sty("pgfplots")), ok(CLEAN_LOG)],
    );
    search_answer(&x, "pgfplots.sty", "pgfplots");
    x.reply("fmtutil", &[], Reply::code(1).stderr("fmtutil: boom"));
    let c = run(
        "di-notice",
        &d,
        &CompileRequest::new().auto_install(true),
        &x,
    )
    .unwrap();
    assert!(
        c.diagnostics
            .notices
            .iter()
            .any(|n| n.contains("format tree")),
        "{:?}",
        c.diagnostics.notices
    );
}

#[test]
fn a_package_install_error_carries_its_details_in_json() {
    let e = CompileError::PackageInstall {
        reason: InstallFailure::InstallFailed,
        source: TlmgrError::Failed {
            message: "nothing was installed: fakebad: the repository served a corrupt file".into(),
        },
        packages: vec!["fakebad".into()],
        problems: vec![tinytex::InstallProblem::new(
            vec!["fakebad".into()],
            tinytex::InstallCause::ChecksumMismatch,
            Some(0),
            "checksums differ for x/fakebad.tar.xz:\n",
        )],
        update_warnings: vec![tinytex::UpdateWarning::new(
            vec!["update".into(), "--self".into()],
            tinytex::InstallCause::DownloadFailed,
            Some(1),
            "could not get texlive.tlpdb from: http://h/tlnet/tlpkg/texlive.tlpdb\n",
        )],
    };
    let v = serde_json::to_value(&e).unwrap();
    assert_eq!(v["code"], "compile.package_install");
    let d = &v["details"];
    assert_eq!(d["reason"], "install_failed", "{v}");
    assert_eq!(d["packages"], serde_json::json!(["fakebad"]));
    assert_eq!(d["problems"][0]["cause"], "checksum_mismatch");
    assert_eq!(d["problems"][0]["packages"], serde_json::json!(["fakebad"]));
    assert_eq!(d["problems"][0]["exit_code"], 0);
    assert_eq!(d["update_warnings"][0]["cause"], "download_failed");
    assert_eq!(
        d["update_warnings"][0]["args"],
        serde_json::json!(["update", "--self"])
    );
    assert_eq!(d["source"]["code"], "tlmgr.failed");
    assert!(
        d["source"]["message"].as_str().unwrap().contains("fakebad"),
        "{v}"
    );
}

#[test]
fn a_tlmgr_command_error_carries_its_details_in_json() {
    let e = TlmgrError::Command {
        program: "tlmgr".into(),
        args: vec!["install".into(), "nosuch_zzz".into()],
        code: Some(1),
        stderr: super::tlmgr_model::fixture_text("install-nosuch", "stderr"),
    };
    let v = serde_json::to_value(&e).unwrap();
    assert_eq!(v["code"], "tlmgr.command_failed");
    let d = &v["details"];
    assert_eq!(d["program"], "tlmgr", "{v}");
    assert_eq!(d["args"], serde_json::json!(["install", "nosuch_zzz"]));
    assert_eq!(d["exit_code"], 1);
    let stderr = d["stderr"].as_str().unwrap();
    assert!(stderr.contains("not present in repository"), "{stderr}");
    assert!(!stderr.contains("is frozen"), "the excerpt: {stderr}");

    let old = serde_json::to_value(TlmgrError::TexLiveTooOld {
        local: 2025,
        remote: 2026,
    })
    .unwrap();
    assert_eq!(
        old["details"],
        serde_json::json!({"local": 2025, "remote": 2026})
    );
    let plain = serde_json::to_value(TlmgrError::Interrupted).unwrap();
    assert!(plain.get("details").is_none(), "{plain}");
}

#[test]
fn a_package_install_message_adds_the_advice_and_the_failed_updates() {
    let mut problem = tinytex::InstallProblem::new(
        vec!["fakebad".into()],
        tinytex::InstallCause::ChecksumMismatch,
        Some(0),
        "checksums differ for x/fakebad.tar.xz:\n",
    );
    problem.repository = Some("https://mirror.example/tlnet".into());
    let advice = problem.advice().unwrap();
    let e = CompileError::PackageInstall {
        reason: InstallFailure::InstallFailed,
        source: TlmgrError::Failed {
            message: "nothing was installed: fakebad: the repository served a corrupt file".into(),
        },
        packages: vec!["fakebad".into()],
        problems: vec![problem],
        update_warnings: vec![tinytex::UpdateWarning::new(
            vec!["update".into(), "--self".into()],
            tinytex::InstallCause::DownloadFailed,
            Some(1),
            "could not get texlive.tlpdb from: http://h/tlnet/tlpkg/texlive.tlpdb\n",
        )],
    };
    assert_eq!(
        e.to_string(),
        format!(
            "package installation failed (package install failed): nothing was installed: \
             fakebad: the repository served a corrupt file\n{advice}\n\
             `tlmgr update --self` failed first: the download from the repository failed"
        )
    );
}

// ---------- search failures (robustness plan, Phase 3) ----------

#[test]
fn a_search_with_the_year_text_is_texlive_too_old_not_no_match() {
    let d = doc();
    let x = tex(&model(&[], &["pgfplots"], &[]));
    x.on("pdflatex", &[], vec![fails(&missing_sty("pgfplots"))]);
    x.reply(
        "tlmgr",
        &["search"],
        super::tlmgr_model::fixture("search-older-remote"),
    );
    match run(
        "er-search-old",
        &d,
        &CompileRequest::new().auto_install(true),
        &x,
    )
    .unwrap_err()
    {
        CompileError::PackageInstall { reason, source, .. } => {
            assert_eq!(reason, InstallFailure::TexLiveTooOld);
            assert!(
                matches!(
                    source,
                    TlmgrError::TexLiveTooOld {
                        local: 2025,
                        remote: 2026
                    }
                ),
                "{source:?}"
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(x.count("tlmgr install"), 0);
}

#[test]
fn a_search_that_fails_otherwise_is_search_failed_with_its_stderr() {
    let d = doc();
    let x = tex(&model(&[], &["pgfplots"], &[]));
    x.on("pdflatex", &[], vec![fails(&missing_sty("pgfplots"))]);
    x.reply(
        "tlmgr",
        &["search"],
        super::tlmgr_model::fixture("download-unreachable"),
    );
    let err = run(
        "er-search-fail",
        &d,
        &CompileRequest::new().auto_install(true),
        &x,
    )
    .unwrap_err();
    let text = err.to_string();
    match err {
        CompileError::PackageInstall {
            reason,
            source,
            packages,
            problems,
            ..
        } => {
            assert_eq!(reason, InstallFailure::SearchFailed);
            assert!(matches!(source, TlmgrError::Command { .. }), "{source:?}");
            assert!(packages.is_empty(), "{packages:?}");
            assert_eq!(problems.len(), 1, "{problems:?}");
            assert_eq!(problems[0].cause, tinytex::InstallCause::SearchFailed);
            assert!(
                problems[0].stderr.contains("could not get texlive.tlpdb"),
                "{}",
                problems[0].stderr
            );
            assert_eq!(
                problems[0].repository.as_deref(),
                Some("http://127.0.0.1:9/tlnet")
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(text.contains("could not get texlive.tlpdb"), "{text}");
    assert_eq!(x.count("tlmgr install"), 0);
}

#[test]
fn a_search_that_finds_nothing_is_still_no_match() {
    let d = doc();
    let x = tex(&model(&[], &[], &[]));
    x.on("pdflatex", &[], vec![fails(&missing_sty("nopkg"))]);
    x.reply(
        "tlmgr",
        &["search"],
        super::tlmgr_model::fixture("search-empty"),
    );
    match run(
        "er-search-empty",
        &d,
        &CompileRequest::new().auto_install(true),
        &x,
    )
    .unwrap_err()
    {
        CompileError::PackageInstall { reason, .. } => assert_eq!(reason, InstallFailure::NoMatch),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_partial_search_result_is_installed_when_another_search_fails() {
    let d = doc();
    let m = model(&[], &["pgfplots"], &[]);
    let x = tex(&m);
    let two = format!("{}{}", missing_sty("pgfplots"), missing_sty("brokensearch"));
    x.on("pdflatex", &[], vec![fails(&two), ok(CLEAN_LOG)]);
    search_answer(&x, "pgfplots.sty", "pgfplots");
    x.reply(
        "tlmgr",
        &["search", "--file", "--global", "/brokensearch.sty"],
        super::tlmgr_model::fixture("download-unreachable"),
    );
    let c = run(
        "er-search-partial",
        &d,
        &CompileRequest::new().auto_install(true),
        &x,
    )
    .unwrap();
    assert_eq!(c.installed_packages, ["pgfplots"]);
}

#[test]
fn a_tool_search_with_the_year_text_is_texlive_too_old_not_a_missing_tool() {
    let d = doc();
    let x = tex(&model(&[], &[], &[]));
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
    x.reply(
        "tlmgr",
        &["search"],
        super::tlmgr_model::fixture("search-older-remote"),
    );
    match run(
        "er-tool-old",
        &d,
        &CompileRequest::new().auto_install(true),
        &x,
    )
    .unwrap_err()
    {
        CompileError::PackageInstall { reason, .. } => {
            assert_eq!(reason, InstallFailure::TexLiveTooOld)
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(x.count("tlmgr install"), 0);
}

#[test]
fn an_install_that_exits_2_fails_the_compile_without_a_retry_or_rerun() {
    let d = doc();
    let m = model(&[], &["pgfplots"], &[(2, false)]);
    let x = tex(&m);
    m.raw("install", super::tlmgr_model::fixture("install-readonly"));
    x.on("pdflatex", &[], vec![fails(&missing_sty("pgfplots"))]);
    search_answer(&x, "pgfplots.sty", "pgfplots");
    match run(
        "er-exit-2",
        &d,
        &CompileRequest::new().auto_install(true),
        &x,
    )
    .unwrap_err()
    {
        CompileError::PackageInstall { problems, .. } => {
            assert_eq!(problems.len(), 1, "{problems:?}");
            assert_eq!(problems[0].cause, tinytex::InstallCause::NoWritePermission);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(x.count("tlmgr install"), 1);
    assert_eq!(x.count("tlmgr update"), 0);
    assert_eq!(x.count("pdflatex"), 1, "no engine rerun");
}
