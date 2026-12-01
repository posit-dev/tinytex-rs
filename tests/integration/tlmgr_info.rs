//! The `info` contract: when a failing `tlmgr info` reply means "these packages
//! are unknown" and when it is a real failure. Every reply is a captured fixture
//! or a variant of one; each test also rules out a plausible wrong rule (a
//! substring match, a status check of `!= 0`, a split on `\n`, a count of names
//! in place of a set).

use tinytex::test_support::{FakeTex, Reply};
use tinytex::{Config, InfoReply, NullObserver, Tlmgr, TlmgrError};

use super::tlmgr_model::{dist, fixture_text};

/// What perl prints on stderr for an unsupported locale, captured on
/// 2026-12-01 (macOS 27.2) with `LC_ALL=xx_XX.UTF-8 perl -e 1`. Every
/// `tlmgr` run prints it first when the user's locale is missing.
const LOCALE_WARNING: &str = "perl: warning: Setting locale failed.\n\
perl: warning: Please check that your locale settings:\n\
\tLC_ALL = \"xx_XX.UTF-8\",\n\
\tLANG = \"en_US.UTF-8\"\n    are supported and installed on your system.\n\
perl: warning: Falling back to a fallback locale (\"en_US.UTF-8\").\n";

fn out(name: &str) -> String {
    fixture_text(name, "stdout")
}

fn err(name: &str) -> String {
    fixture_text(name, "stderr")
}

/// `info` of `asked` against one reply.
fn ask(reply: Reply, asked: &[&str]) -> Result<InfoReply, TlmgrError> {
    let d = dist("info-contract");
    let x = FakeTex::new();
    x.reply("tlmgr", &["info"], reply);
    let cfg = Config::default();
    let asked: Vec<String> = asked.iter().map(|s| (*s).to_owned()).collect();
    Tlmgr::new(&d, &cfg, &x, &NullObserver).info(&asked, &["name"], true)
}

/// The reply as `(rows, unknown)`, or a panic naming the error.
fn got(r: Result<InfoReply, TlmgrError>) -> (Vec<Vec<String>>, Vec<String>) {
    let r = r.unwrap_or_else(|e| panic!("expected rows, got {e:?}"));
    (r.rows, r.unknown)
}

fn none() -> Vec<Vec<String>> {
    Vec::new()
}

fn assert_failed(r: Result<InfoReply, TlmgrError>) {
    match r {
        Err(TlmgrError::Command { .. }) => {}
        other => panic!("expected TlmgrError::Command, got {other:?}"),
    }
}

// ---------- unknown packages ----------

#[test]
fn unknown_after_locale_warnings() {
    let stderr = format!("{LOCALE_WARNING}{}", err("info-unknown"));
    let r = ask(Reply::code(1).stderr(stderr), &["nosuch_zzz"]);
    assert_eq!(got(r), (none(), vec!["nosuch_zzz".to_owned()]));
}

#[test]
fn unknown_under_another_program_name() {
    let stderr = err("info-unknown").replace("tlmgr: ", "tlmgr.pl: ");
    let r = ask(Reply::code(1).stderr(stderr), &["nosuch_zzz"]);
    assert_eq!(got(r), (none(), vec!["nosuch_zzz".to_owned()]));
}

#[test]
fn unknown_with_crlf_line_endings() {
    let stderr = err("info-unknown").replace('\n', "\r\n");
    assert!(stderr.contains("!\r\n"));
    let r = ask(Reply::code(1).stderr(stderr), &["nosuch_zzz"]);
    assert_eq!(got(r), (none(), vec!["nosuch_zzz".to_owned()]));
}

#[test]
fn mixed_with_crlf_line_endings() {
    let reply = Reply::code(1)
        .stdout(out("info-mixed").replace('\n', "\r\n"))
        .stderr(err("info-mixed").replace('\n', "\r\n"));
    let r = ask(reply, &["framed", "animate", "ocgx2"]);
    assert_eq!(
        got(r),
        (
            vec![vec!["framed".to_owned()]],
            vec!["animate".to_owned(), "ocgx2".to_owned()]
        )
    );
}

#[test]
fn mixed_list_returns_the_known_rows() {
    let reply = Reply::code(1)
        .stdout(out("info-mixed"))
        .stderr(err("info-mixed"));
    let r = ask(reply, &["framed", "animate", "ocgx2"]);
    assert_eq!(
        got(r),
        (
            vec![vec!["framed".to_owned()]],
            vec!["animate".to_owned(), "ocgx2".to_owned()]
        )
    );
}

#[test]
fn duplicate_requested_names_are_one_name() {
    let r = ask(
        Reply::code(1).stderr(err("info-missing")),
        &["animate", "animate"],
    );
    assert_eq!(got(r), (none(), vec!["animate".to_owned()]));
    let reply = Reply::code(1)
        .stdout(out("info-mixed"))
        .stderr(err("info-mixed"));
    // Out of alphabetical order: `unknown` keeps the order requested.
    let r = ask(reply, &["framed", "ocgx2", "framed", "animate", "ocgx2"]);
    assert_eq!(
        got(r),
        (
            vec![vec!["framed".to_owned()]],
            vec!["ocgx2".to_owned(), "animate".to_owned()]
        )
    );
}

#[test]
fn a_name_with_regex_metacharacters_matches_itself() {
    let stderr = err("info-missing").replace("animate", "biber.universal-darwin");
    let r = ask(Reply::code(1).stderr(stderr), &["biber.universal-darwin"]);
    assert_eq!(got(r), (none(), vec!["biber.universal-darwin".to_owned()]));
}

// ---------- real failures ----------

#[test]
fn a_different_package_named_is_a_failure() {
    // `animate` is a substring of `animate-extra`: a substring match passes.
    let stderr = err("info-missing").replace("animate", "animate-extra");
    assert_failed(ask(Reply::code(1).stderr(stderr), &["animate"]));
}

#[test]
fn a_regex_metacharacter_is_matched_literally() {
    let stderr = err("info-missing").replace("animate", "biberXuniversal-darwin");
    assert_failed(ask(
        Reply::code(1).stderr(stderr),
        &["biber.universal-darwin"],
    ));
}

#[test]
fn a_tldie_with_no_package_line_is_a_failure() {
    // Exit 1, empty stdout, the program named by its full path.
    let reply = Reply::code(1).stderr(err("download-unreachable"));
    assert_failed(ask(reply, &["animate"]));
}

#[test]
fn a_plain_die_is_a_failure() {
    let reply = Reply::code(2).stderr(err("install-readonly"));
    assert_failed(ask(reply, &["animate"]));
}

#[test]
fn unknown_lines_with_status_2_or_3_are_a_failure() {
    // tlmgr's status is a bitmask: 2 is an error, 3 an error and a warning.
    for code in [2, 3] {
        let reply = Reply::code(code).stderr(err("info-missing"));
        assert_failed(ask(reply, &["animate"]));
    }
}

#[test]
fn rows_and_a_tldie_naming_no_package_are_a_failure() {
    let reply = Reply::code(1)
        .stdout(out("info-mixed"))
        .stderr(err("download-unreachable"));
    assert_failed(ask(reply, &["framed", "animate"]));
}

#[test]
fn rows_and_unknown_lines_short_of_the_request_are_a_failure() {
    let stderr = err("info-mixed").replace("tlmgr: package ocgx2 not locally!\n", "");
    let reply = Reply::code(1).stdout(out("info-mixed")).stderr(stderr);
    assert_failed(ask(reply, &["framed", "animate", "ocgx2"]));
}

#[test]
fn an_unrequested_name_does_not_stand_in_for_a_requested_one() {
    // Three lines for three names, but `ocgx2` is never accounted for.
    let stderr = err("info-mixed").replace("ocgx2", "zzz_other");
    let reply = Reply::code(1).stdout(out("info-mixed")).stderr(stderr);
    assert_failed(ask(reply, &["framed", "animate", "ocgx2"]));
}

#[test]
fn a_nonzero_exit_with_rows_and_no_unknown_line_is_a_failure() {
    let stderr: String = err("info-mixed")
        .lines()
        .filter(|l| !l.contains(" not locally!"))
        .map(|l| format!("{l}\n"))
        .collect();
    let reply = Reply::code(1).stdout(out("info-mixed")).stderr(stderr);
    assert_failed(ask(reply, &["framed"]));
}

// ---------- success ----------

#[test]
fn an_installed_package_has_a_row_and_no_unknown_name() {
    let reply = Reply::ok().stdout(out("info-installed"));
    assert_eq!(
        got(ask(reply, &["framed"])),
        (vec![vec!["framed".to_owned()]], vec![])
    );
}
