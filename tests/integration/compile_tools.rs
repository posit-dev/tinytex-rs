//! Auxiliary tools that are missing or cannot run (robustness plan, Phase
//! 6): a missing `bibtex`, `biber`, or `makeindex` is not reported as a
//! missing engine, and a `biber` that prints `lipo`'s usage (TinyTeX's
//! universal `biber` 2.21 on macOS 27; fixture `biber-lipo`) is reported as
//! incompatible, by its text and not by its exit status.

use std::io;

use tinytex::test_support::{FakeTex, Reply};
use tinytex::{Bib, CompileError, CompileRequest, OnBibFailure, ToolFault, ToolKind};

use super::compile_support::*;
use super::tlmgr_model::model;

fn not_found() -> Reply {
    Reply::ok().fails(io::ErrorKind::NotFound)
}

/// An engine run that leaves `files`, for a tool to pick up.
fn engine_leaving(x: &FakeTex, files: &[(&str, &str)]) {
    x.on("pdflatex", &[], vec![ok_with(CLEAN_LOG, files)]);
}

const BIBTEX_AUX: &str = "\\citation{a}\n\\bibstyle{plain}\n\\bibdata{refs}\n";

fn assert_missing_auxiliary(err: CompileError, name: &str) {
    let text = err.to_string();
    match err {
        CompileError::EngineNotFound { tool, kind } => {
            assert_eq!((tool.as_str(), kind), (name, ToolKind::Auxiliary))
        }
        other => panic!("{other:?}"),
    }
    assert!(text.contains("auxiliary tool"), "{text}");
}

#[test]
fn a_missing_bibtex_biber_or_makeindex_is_an_auxiliary_tool() {
    for (tool, files) in [
        ("bibtex", vec![("doc.aux", BIBTEX_AUX)]),
        ("biber", vec![("doc.bcf", "<bcf/>")]),
        ("makeindex", vec![("doc.idx", "\\indexentry{a}{1}\n")]),
    ] {
        let d = doc();
        let x = tex(&model(&[], &[], &[]));
        engine_leaving(&x, &files);
        x.reply(tool, &[], not_found());
        let err = run(
            &format!("aux-missing-{tool}"),
            &d,
            &CompileRequest::new(),
            &x,
        )
        .unwrap_err();
        assert_missing_auxiliary(err, tool);
    }
}

#[test]
fn a_missing_override_for_an_index_tool_is_an_auxiliary_tool() {
    let d = doc();
    let x = tex(&model(&[], &[], &[]));
    engine_leaving(&x, &[("doc.idx", "\\indexentry{a}{1}\n")]);
    let mut req = CompileRequest::new();
    req.tools.makeindex = Some(d.path("no-such-makeindex"));
    let err = run("aux-override", &d, &req, &x).unwrap_err();
    assert_missing_auxiliary(err, "makeindex");
}

fn assert_lipo(err: CompileError, name: &str, status: Option<i32>) {
    let text = err.to_string();
    match err {
        CompileError::ToolIncompatible {
            tool,
            fault,
            macos,
            output,
            exit_code,
        } => {
            assert_eq!(tool, name);
            assert_eq!(fault, ToolFault::LipoExtractFamily);
            assert_eq!(exit_code, status);
            assert_eq!(macos.is_some(), cfg!(target_os = "macos"), "{macos:?}");
            assert!(output.starts_with("usage: lipo <input_file>"), "{output}");
            assert!(output.lines().count() <= 20, "bounded: {output}");
        }
        other => panic!("{other:?}"),
    }
    assert!(text.contains("lipo -extract_family"), "{text}");
    assert!(text.contains("plk/biber#510"), "{text}");
}

#[test]
fn a_biber_that_prints_lipo_usage_is_incompatible_under_either_bib_failure_setting() {
    for on_failure in [OnBibFailure::Error, OnBibFailure::Warn] {
        let d = doc();
        let x = tex(&model(&[], &[], &[]));
        engine_leaving(&x, &[("doc.bcf", "<bcf/>")]);
        x.reply("biber", &[], biber_lipo());
        let req = CompileRequest::new().on_bib_failure(on_failure);
        let err = run(&format!("lipo-{on_failure:?}"), &d, &req, &x).unwrap_err();
        assert_lipo(err, "biber", Some(255));
    }
}

#[test]
fn the_lipo_text_decides_not_the_exit_status() {
    // The captured text with exit 1, from the index tool: still the fault.
    let d = doc();
    let x = tex(&model(&[], &[], &[]));
    engine_leaving(&x, &[("doc.idx", "\\indexentry{a}{1}\n")]);
    let stderr = super::tlmgr_model::fixture_text("biber-lipo", "stderr");
    x.reply("makeindex", &[], Reply::code(1).stderr(stderr));
    let err = run("lipo-index", &d, &CompileRequest::new(), &x).unwrap_err();
    assert_lipo(err, "makeindex", Some(1));
}

#[test]
fn a_tool_that_exits_255_without_the_lipo_text_is_an_ordinary_failure() {
    let d = doc();
    let x = tex(&model(&[], &[], &[]));
    engine_leaving(&x, &[("doc.bcf", "<bcf/>")]);
    x.reply(
        "biber",
        &[],
        Reply::code(255).stderr("ERROR - Cannot find 'refs.bib'!\n"),
    );
    let req = CompileRequest::new().on_bib_failure(OnBibFailure::Error);
    match run("biber-255", &d, &req, &x).unwrap_err() {
        CompileError::Bibliography { engine, .. } => assert_eq!(engine, "biber"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn output_that_merely_mentions_lipo_is_not_the_fault() {
    let d = doc();
    let x = tex(&model(&[], &[], &[]));
    engine_leaving(&x, &[("doc.aux", BIBTEX_AUX)]);
    x.reply(
        "bibtex",
        &[],
        Reply::code(2).stdout(
            "I couldn't open database file refs.bib\nthe notes quote usage: lipo <input_file> <command> mid-line\n",
        ),
    );
    let req = CompileRequest::new()
        .bib(Bib::Bibtex)
        .on_bib_failure(OnBibFailure::Error);
    match run("lipo-mention", &d, &req, &x).unwrap_err() {
        CompileError::Bibliography { engine, .. } => assert_eq!(engine, "bibtex"),
        other => panic!("{other:?}"),
    }
}
