//! The log parsers against logs captured from real engine runs (the
//! "Captured logs, Phase 5 audit" section of `tests/fixtures/log/README.md`).
//!
//! `log.rs` tests most matchers with one-line text copied from upstream
//! suites. These tests run each matcher family against the whole log that a
//! real engine wrote, which is the shape the compile loop actually reads. Each
//! test names the matcher it covers; the audit table is in q2's
//! `2026-11-24-tinytex-install-testing-gaps.md`, Phase 5.

use tinytex::log::{
    SearchTerm, accessibility, index_error, latex_error, missing_packages, needs_rerun,
};

const FONT_TAIL: &str = "(-(Bold|Italic|Regular).*)?[.](tfm|afm|mf|otf|ttf)";

fn font_term(font: &str) -> SearchTerm {
    let font = font.split_whitespace().collect::<Vec<_>>().join("\\s*");
    SearchTerm::File(format!("/{font}{FONT_TAIL}"))
}

fn file(name: &str) -> SearchTerm {
    SearchTerm::File(format!("/{name}"))
}

fn pkg(name: &str) -> SearchTerm {
    SearchTerm::Package(name.to_string())
}

// ---------------------------------------------------------------- fonts

/// Matcher `! Font <cs>=<name> ... not loadable`. A font loaded without
/// `at <size>` has nothing between the name and `not loadable`.
#[test]
fn a_font_without_a_size_keeps_its_whole_name() {
    let log = include_str!("../fixtures/log/real-font-no-size.log");
    assert_eq!(missing_packages(log, None), vec![font_term("nosuchfontzz")]);
}

/// Matchers `! .*The font "X" cannot be found` and the `(fontspec)` continuation
/// line, which both match the same real xelatex error.
#[test]
fn a_real_fontspec_error_names_the_font_once() {
    let log = include_str!("../fixtures/log/real-fontspec-xelatex.log");
    assert_eq!(missing_packages(log, None), vec![font_term("NoSuchFontZZ")]);
    let log = include_str!("../fixtures/log/real-fontspec-spaces-xelatex.log");
    assert_eq!(
        missing_packages(log, None),
        vec![font_term("No Such Font ZZ")]
    );
}

// ---------------------------------------------------------------- files

/// Matcher `! LaTeX Error: File 'x' not found` for `\input{x}`, and
/// `! I can't find file` for the primitive `\input x`.
#[test]
fn a_missing_input_file_is_named_as_the_engine_wrote_it() {
    let braced = include_str!("../fixtures/log/real-input-braced.log");
    assert_eq!(
        missing_packages(braced, None),
        vec![file("nosuchfilezz.tex")]
    );
    let primitive = include_str!("../fixtures/log/real-input-primitive.log");
    assert_eq!(
        missing_packages(primitive, None),
        vec![file("nosuchfilezz")]
    );
}

/// Matcher `! Package fontenc Error: Encoding file 'x' not found`, which the
/// general `File ... not found` matcher picks up.
#[test]
fn a_missing_encoding_definition_is_named() {
    let log = include_str!("../fixtures/log/real-encoding-file.log");
    assert_eq!(missing_packages(log, None), vec![file("lgrenc.def")]);
}

/// Matcher `No file X.fd.`: the name is lowercased. The run succeeds (a
/// warning, not an error), so the compile loop never reads this term.
#[test]
fn a_missing_font_definition_file_is_lowercased() {
    let log = include_str!("../fixtures/log/real-fd-missing.log");
    assert_eq!(missing_packages(log, None), vec![file("ot1zzfam.fd")]);
}

/// Matcher `\(file X\): cannot open`: a map file that names an encoding
/// that does not exist.
#[test]
fn a_missing_pdftex_encoding_file_is_named() {
    let log = include_str!("../fixtures/log/real-pdftex-encoding-file.log");
    assert_eq!(missing_packages(log, None), vec![file("nosuchenczz.enc")]);
}

/// Matcher `Unknown option 'x'` (babel), which adds `.ldf`.
#[test]
fn an_unknown_babel_option_is_searched_as_a_language_definition_file() {
    let log = include_str!("../fixtures/log/real-babel-unknown-option.log");
    assert_eq!(missing_packages(log, None), vec![file("nosuchlangzz.ldf")]);
}

/// Matchers for `epstopdf`: the engine reports the converted file as missing
/// (the `eps-converted-to.pdf` matcher), and the general `File ... not found`
/// matcher also reports it.
#[test]
fn a_missing_epstopdf_conversion_names_epstopdf() {
    let log = include_str!("../fixtures/log/real-epstopdf.log");
    let found = missing_packages(log, None);
    assert_eq!(found.first(), Some(&file("epstopdf")));
    assert!(found.contains(&file("logo-eps-converted-to.pdf")));
}

/// The tikz matcher: it needs a `! Package tikz Error:` in the log. The
/// real log also names `tikzlibrarytopaths.code.tex`, a library that loaded
/// fine, because the matcher reads any line that mentions a library file.
#[test]
fn a_missing_tikz_library_is_named() {
    let log = include_str!("../fixtures/log/real-tikz-library.log");
    let found = missing_packages(log, None);
    assert!(
        found.contains(&file("tikzlibrarynosuchlibzz.code.tex")),
        "{found:?}"
    );
}

/// Matcher `No support files for \DocumentMetadata found` names `latex-lab`.
/// The same document with `latex-lab` present is a near miss and finds
/// nothing.
#[test]
fn documentmetadata_without_latex_lab_names_the_package() {
    let log = include_str!("../fixtures/log/real-documentmetadata-no-latex-lab.log");
    assert_eq!(missing_packages(log, None), vec![pkg("latex-lab")]);
    let healthy = include_str!("../fixtures/log/real-documentmetadata-ok.log");
    assert!(missing_packages(healthy, None).is_empty());
}

// ---------------------------------------------------------------- near misses

/// Healthy logs from a babel run, a `\DocumentMetadata` run, and the two
/// tagged-PDF runs name no package: a matcher that was loosened to match more
/// text fails here.
#[test]
fn healthy_real_logs_name_no_package() {
    for log in [
        include_str!("../fixtures/log/real-babel-ok.log"),
        include_str!("../fixtures/log/real-documentmetadata-ok.log"),
        include_str!("../fixtures/log/real-tagpdf-no-alt.log"),
        include_str!("../fixtures/log/real-tagpdf-no-language.log"),
        include_str!("../fixtures/log/engine-clean.log"),
        include_str!("../fixtures/log/engine-rerun.log"),
    ] {
        assert_eq!(missing_packages(log, None), Vec::<SearchTerm>::new());
        assert!(latex_error(log, None).is_none());
    }
}

// ---------------------------------------------------------------- rerun

/// `needs_rerun` on a healthy first pass with an `\DocumentMetadata`
/// preamble: only the missing `.aux` asks for the rerun.
#[test]
fn a_first_pass_without_aux_asks_for_a_rerun() {
    let log = include_str!("../fixtures/log/real-babel-ok.log");
    assert!(log.contains("No file doc.aux."));
    assert!(needs_rerun(log));
}

// ---------------------------------------------------------------- accessibility and index

/// `tagpdf`: the missing alternative text names the image, and a tagpdf
/// warning that is not about alt text (here a missing package) is kept
/// verbatim; the language warning sets its flag.
#[test]
fn tagpdf_warnings_from_real_runs() {
    let alt = accessibility(include_str!("../fixtures/log/real-tagpdf-no-alt.log"));
    assert_eq!(alt.missing_alt_text, vec!["img.png".to_string()]);
    assert!(!alt.missing_language);
    assert_eq!(
        alt.other_warnings,
        vec!["The package unicode-math is missing".to_string()]
    );
    let lang = accessibility(include_str!("../fixtures/log/real-tagpdf-no-language.log"));
    assert!(lang.missing_alt_text.is_empty());
    assert!(lang.missing_language);
}

/// `index_error` reads makeindex's transcript: the first `   -- ` line, which
/// is the error and not the later warning.
#[test]
fn makeindex_errors_from_a_real_transcript() {
    let ilg = include_str!("../fixtures/log/real-makeindex-errors.ilg");
    assert_eq!(
        index_error(ilg).as_deref(),
        Some("Incomplete first argument (premature LFD).")
    );
}
