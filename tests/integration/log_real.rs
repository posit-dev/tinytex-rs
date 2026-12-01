//! The log parsers against logs captured from real engine runs (the
//! "Captured logs, Phase 5 audit" section of `tests/fixtures/log/README.md`).
//!
//! `log.rs` tests most matchers with one-line text copied from upstream
//! suites. These tests run each matcher family against the whole log that a
//! real engine wrote, which is the shape the compile loop actually reads. Each
//! test names the matcher it covers; the audit table is in q2's
//! `2026-11-24-tinytex-install-testing-gaps.md`, Phase 5.

use tinytex::log::{
    SearchTerm, accessibility, index_error, latex_error, missing_modules, missing_packages,
    needs_rerun,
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

/// Only the library the error names is searched: the loaded
/// `tikzlibrarytopaths.code.tex` in the same real log is not.
#[test]
fn a_loaded_tikz_library_is_not_searched() {
    let log = include_str!("../fixtures/log/real-tikz-library.log");
    assert_eq!(
        missing_packages(log, None),
        vec![file("tikzlibrarynosuchlibzz.code.tex")]
    );
    // A different tikz error with the same library loaded names nothing.
    let other = "(/t/tikz/libraries/tikzlibrarytopaths.code.tex\nFile: tikzlibrarytopaths.code.tex 2025-08-29 v3.1.11a\n)\n! Package tikz Error: Giving up on this path. Did you forget a semicolon?.\n";
    assert!(missing_packages(other, None).is_empty());
}

/// A typo in a healthy install is not an `l3backend` mismatch: every
/// pdflatex log carries a `File: l3backend-pdftex.def` line.
#[test]
fn an_ordinary_undefined_control_sequence_does_not_search_l3backend() {
    let log = include_str!("../fixtures/log/real-undefined-cs.log");
    assert!(log.contains("! Undefined control sequence"));
    assert!(log.contains("File: l3backend-pdftex.def"));
    assert!(missing_packages(log, None).is_empty());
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

// ---------------------------------------------------------------- packages installed in the copy
// (`ctex`, `pdfx`, `glossaries`, `datetime2`, `marginnote`, installed with
// `tlmgr install` into the disposable copy; see the README.)

/// Matcher `Package pdfx Error: No color profile X`, with `colorprofiles`
/// moved aside in the copy for the failing run.
#[test]
fn pdfx_without_color_profiles_names_the_sty() {
    let log = include_str!("../fixtures/log/real-pdfx-no-color-profile.log");
    assert_eq!(missing_packages(log, None), vec![file("colorprofiles.sty")]);
}

/// A truly missing `fandol` under xelatex fails in `fontspec`, so the font
/// matcher finds it; the `CTeX fontset ... is unavailable` matcher is not
/// involved.
#[test]
fn a_missing_fandol_font_is_found_through_fontspec() {
    let log = include_str!("../fixtures/log/real-ctex-fandol-missing-xelatex.log");
    assert_eq!(
        missing_packages(log, None),
        vec![font_term("FandolSong-Regular")]
    );
}

/// Matcher `! CTeX fontset 'X' is unavailable`. ctex 2.5 words the error
/// `! Critical Package ctex Error: CTeX fontset 'fandol' is unavailable`, which
/// the matcher (it wants `! CTeX fontset` at the start) does not read. The log
/// is from a run where `fandol` is installed but pdflatex cannot use it, so
/// naming `fandol` would not help; the test pins that nothing is named.
/// The error text itself still reaches `latex_error`.
#[test]
fn the_real_ctex_fontset_errors_name_no_package() {
    let unavailable = include_str!("../fixtures/log/real-ctex-fontset-unavailable-pdflatex.log");
    assert!(missing_packages(unavailable, None).is_empty());
    assert!(
        latex_error(unavailable, None)
            .unwrap()
            .summary
            .contains("CTeX fontset `fandol' is unavailable")
    );
    let not_found = include_str!("../fixtures/log/real-ctex-fontset-not-found.log");
    assert!(missing_packages(not_found, None).is_empty());
    assert!(
        latex_error(not_found, None)
            .unwrap()
            .summary
            .contains("could not be found")
    );
}

/// `missing_modules`: the `glossaries` language-module warning and the
/// `datetime2` one, from real runs where the module package is not installed.
#[test]
fn missing_language_modules_from_real_warnings() {
    let glossaries = include_str!("../fixtures/log/real-glossaries-no-language-module.log");
    assert_eq!(missing_modules(glossaries), vec!["glossaries-english"]);
    let datetime2 = include_str!("../fixtures/log/real-datetime2-module-missing.log");
    assert_eq!(missing_modules(datetime2), vec!["datetime2-english"]);
    // Near misses: logs with no such warning.
    assert!(missing_modules(include_str!("../fixtures/log/real-babel-ok.log")).is_empty());
    assert!(
        missing_modules(include_str!("../fixtures/log/real-marginnote-resolved.log")).is_empty()
    );
}

/// `needs_rerun`'s `marginnote` branch: with the first pass's `No file
/// doc.aux.` and `Rerun to get` lines removed, the unresolved `\@mn@currxpos` position alone asks
/// for another run, and the resolved log does not.
#[test]
fn marginnote_asks_for_a_rerun_until_its_position_is_known() {
    let first = include_str!("../fixtures/log/real-marginnote-first-pass.log");
    assert!(first.contains("xpos seems to be \\@mn@currxpos"));
    let without_aux: String = first
        .lines()
        .filter(|l| !l.starts_with("No file ") && !l.contains("Rerun to get"))
        .map(|l| format!("{l}\n"))
        .collect();
    assert!(needs_rerun(&without_aux));
    let second = include_str!("../fixtures/log/real-marginnote-resolved.log");
    assert!(!needs_rerun(second));
}

// ---------------------------------------------------------------- classes and fonts made by mktexpk

/// Matcher `! LaTeX Error: File 'X' not found` for a document class.
#[test]
fn a_missing_document_class_is_named() {
    let log = include_str!("../fixtures/log/real-class-missing.log");
    assert_eq!(missing_packages(log, None), vec![file("nosuchclasszz.cls")]);
}

/// A font that needs a PK file, with `mf` and `mf-nowin` absent so that
/// `mktexpk` fails. The engine log has the `!pdfTeX error ... Font cmr10 at
/// 740 not found` line (matcher `!... error: ... (file X)`), and `mktexpk`
/// wrote `missfont.log`, which adds its command.
#[test]
fn a_font_with_no_pk_file_is_found_in_the_log_and_missfont_log() {
    let log = include_str!("../fixtures/log/real-font-pk-missing.log");
    let missfont = include_str!("../fixtures/log/real-missfont.log");
    assert_eq!(missing_packages(log, None), vec![font_term("cmr10")]);
    assert_eq!(
        missing_packages(log, Some(missfont)),
        vec![font_term("cmr10"), file("mktexpk")]
    );
}

/// The `command not found` matcher reads the line `mktexpk` prints when `mf`
/// is absent. That line is on `stderr`, and the compile loop reads only the
/// engine's `.log` file and `missfont.log`, so in a real run this matcher
/// never sees it (the `.log` has no such line). The test pins that the
/// matcher works on the real text and that the `.log` does not carry it.
#[test]
fn command_not_found_is_on_stderr_and_not_in_the_log() {
    let stderr = include_str!("../fixtures/log/real-mktexpk-stderr.txt");
    assert_eq!(missing_packages(stderr, None), vec![file("mf")]);
    let log = include_str!("../fixtures/log/real-font-pk-missing.log");
    assert!(!log.contains("command not found"));
}
