//! [`Tlmgr`]: the `tlmgr` wrapper, its result and error types, and the
//! install policy of design section 3.2.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Arc, LazyLock};

use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};

use crate::config::Config;
use regex::Regex;

use crate::ErrorCode;
pub use crate::detect::TlVersion;
use crate::detect::{Distribution, parse_tl_version};
use crate::exec::{CommandSpec, Event, Exec, Observer};
use crate::lock::{Entry, Flags, InstallGuard, TlpdbStamp};
use crate::log::{SearchTerm, missing_packages};

/// What [`Tlmgr::install`] did, per package.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct InstallOutcome {
    /// Missing before, present after.
    pub installed: Vec<String>,
    /// Present before the call (or by the time the lock was taken).
    pub already_present: Vec<String>,
    /// Still missing after the retry.
    pub failed: Vec<String>,
    /// Non-fatal `fmtutil` failures from format rebuilds the install ran.
    pub warnings: Vec<FmtutilWarning>,
    /// Why the packages in `failed` are missing, from the last `tlmgr install`
    /// that ran. Empty when `failed` is empty.
    #[serde(default)]
    pub problems: Vec<InstallProblem>,
    /// The updates the install ran that failed. A failed update does not stop
    /// the install; this keeps its cause for when the install fails too.
    #[serde(default)]
    pub update_warnings: Vec<UpdateWarning>,
}

/// Why a `tlmgr` install or update failed, read from its exit status and
/// stderr.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum InstallCause {
    /// The installation is not writable by this user.
    NoWritePermission,
    /// The repository served a file whose checksum is wrong.
    ChecksumMismatch,
    /// A file or the package database could not be downloaded.
    DownloadFailed,
    /// The local TeX Live is older than the repository.
    TexLiveTooOld,
    /// The repository has no such package.
    NotInRepository,
    /// `tlmgr search` failed.
    SearchFailed,
    /// `tlmgr` exited 0 but the package is not installed.
    SilentRejection,
    /// `tlmgr` itself must be updated first.
    TlmgrOutdated,
    /// None of the above.
    Other,
}

impl std::fmt::Display for InstallCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            InstallCause::NoWritePermission => "no permission to change the installation",
            InstallCause::ChecksumMismatch => "the repository served a corrupt file",
            InstallCause::DownloadFailed => "the download from the repository failed",
            InstallCause::TexLiveTooOld => "TeX Live is older than the repository",
            InstallCause::NotInRepository => "not in the repository",
            InstallCause::SearchFailed => "the package search failed",
            InstallCause::SilentRejection => "tlmgr exited 0 but did not install it",
            InstallCause::TlmgrOutdated => "tlmgr itself needs to be updated",
            InstallCause::Other => "tlmgr failed",
        })
    }
}

impl std::fmt::Display for InstallProblem {
    /// `pkg1, pkg2: cause`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.packages.join(", "), self.cause)
    }
}

/// Packages that one cause left missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct InstallProblem {
    /// The packages this cause explains, a subset of [`InstallOutcome::failed`].
    pub packages: Vec<String>,
    pub cause: InstallCause,
    /// The exit status of the `tlmgr install` call.
    pub exit_code: Option<i32>,
    /// A bounded excerpt of its stderr ([`stderr_excerpt`]).
    pub stderr: String,
    /// The repository the call used, when its output names it.
    #[serde(default)]
    pub repository: Option<String>,
    /// The TeX Live year of a frozen repository, read from the banner `tlmgr`
    /// prints when the tree is an older release than the current one.
    #[serde(default)]
    pub frozen_year: Option<u32>,
}

impl InstallProblem {
    /// A problem; `stderr` is cut with [`stderr_excerpt`].
    pub fn new(
        packages: Vec<String>,
        cause: InstallCause,
        exit_code: Option<i32>,
        stderr: &str,
    ) -> Self {
        Self {
            packages,
            cause,
            exit_code,
            stderr: stderr_excerpt(stderr),
            repository: None,
            frozen_year: None,
        }
    }

    /// What happened and what the user can do, for a repository that served a
    /// corrupt file or could not be reached; `None` for other causes.
    pub fn advice(&self) -> Option<String> {
        let repo = match &self.repository {
            Some(r) => format!("the repository {r}"),
            None => "the repository in use".to_owned(),
        };
        let what = match self.cause {
            InstallCause::ChecksumMismatch => format!(
                "{} served a corrupt or incomplete file, so tlmgr did not install it. A mirror \
                 part way through an update does this",
                capitalized(&repo)
            ),
            InstallCause::DownloadFailed => {
                format!("Files could not be downloaded from {repo}. Check the network connection")
            }
            _ => return None,
        };
        let mut text = format!(
            "{what}: try again later, or choose another repository for this run only by \
             passing `--repository URL` (the CLI's flag, `Config::repository`, or \
             `Config::tlmgr_opts`)."
        );
        if let Some(year) = self.frozen_year {
            text.push_str(&format!(
                " TeX Live {year} is an older release, so the repository must be its frozen \
                 archive: {} or the same path on another mirror listed at \
                 https://tug.org/historic/.",
                frozen_url(year)
            ));
        }
        Some(text)
    }
}

/// A `tlmgr update` that an install ran and that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct UpdateWarning {
    /// The update's arguments, such as `["update", "--self"]`.
    pub args: Vec<String>,
    pub cause: InstallCause,
    pub exit_code: Option<i32>,
    /// A bounded excerpt of its stderr ([`stderr_excerpt`]).
    pub stderr: String,
}

impl UpdateWarning {
    /// A warning; `stderr` is cut with [`stderr_excerpt`].
    pub fn new(
        args: Vec<String>,
        cause: InstallCause,
        exit_code: Option<i32>,
        stderr: &str,
    ) -> Self {
        Self {
            args,
            cause,
            exit_code,
            stderr: stderr_excerpt(stderr),
        }
    }
}

/// The frozen archive of a past TeX Live release on the TUG historic mirror.
fn frozen_url(year: u32) -> String {
    format!("https://ftp.math.utah.edu/pub/tex/historic/systems/texlive/{year}/tlnet-final")
}

fn capitalized(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Where `tlmgr` names the repository it uses: the first stdout line of an
/// action, or the failure to load its database.
static REPOSITORY: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    let re = |r: &str| Regex::new(r).expect("valid regex");
    vec![
        re(r"(?m)^tlmgr: package repository (\S+)"),
        re(r"could not get texlive\.tlpdb from: (\S+?)/tlpkg/texlive\.tlpdb"),
        re(r"Cannot load TeX Live database from (\S+)"),
        re(r"not a directory, not loading: (\S+)"),
    ]
});

/// The repository a `tlmgr` call used, from its stdout or stderr.
fn repository_named(stdout: &str, stderr: &str) -> Option<String> {
    [stdout, stderr].iter().find_map(|text| {
        REPOSITORY
            .iter()
            .find_map(|re| re.captures(text).map(|c| c[1].to_owned()))
    })
}

/// The problem a failed `tlmgr search` leaves: no package named, cause
/// [`InstallCause::SearchFailed`], and the command's status, stderr, and
/// repository. `None` for an error that is not a failed command.
pub(crate) fn search_problem(e: &TlmgrError) -> Option<InstallProblem> {
    let TlmgrError::Command { code, stderr, .. } = e else {
        return None;
    };
    let mut p = InstallProblem::new(Vec::new(), InstallCause::SearchFailed, *code, stderr);
    p.repository = repository_named("", stderr);
    p.frozen_year = frozen_year(stderr);
    Some(p)
}

/// The year of the frozen-repository banner in `stderr`.
fn frozen_year(stderr: &str) -> Option<u32> {
    stderr
        .lines()
        .find(|l| FROZEN_BANNER.is_match(l))
        .and_then(|l| l.split_whitespace().nth(2))
        .and_then(|y| y.parse().ok())
}

/// The most lines of a [`stderr_excerpt`].
const EXCERPT_LINES: usize = 20;
/// The most bytes of a [`stderr_excerpt`].
const EXCERPT_BYTES: usize = 2000;

/// A bounded excerpt of a `tlmgr` stderr, for messages: line endings become
/// LF, the frozen-repository banner (not an error) is dropped, and the last
/// 20 lines are kept, at most 2000 bytes, cut at a character boundary.
pub fn stderr_excerpt(stderr: &str) -> String {
    let text = without_banner(&stderr.replace("\r\n", "\n"));
    let lines: Vec<&str> = text.trim_matches('\n').lines().collect();
    let tail = lines[lines.len().saturating_sub(EXCERPT_LINES)..].join("\n");
    if tail.len() <= EXCERPT_BYTES {
        return tail;
    }
    let mut start = tail.len() - EXCERPT_BYTES;
    while !tail.is_char_boundary(start) {
        start += 1;
    }
    tail[start..].to_owned()
}

/// The first line of the banner that every call against a frozen repository
/// prints on stderr (fixture `install-ok`).
static FROZEN_BANNER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^TeX Live \d{4} is frozen\s*$").expect("valid regex"));

/// `text` without the frozen-repository banner: from its first line through
/// the `https://tug.org/texlive` line that ends it, and the blank line after.
fn without_banner(text: &str) -> String {
    let mut out = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if !FROZEN_BANNER.is_match(line) {
            out.push(line);
            continue;
        }
        for l in lines.by_ref() {
            if l.trim().starts_with("https://tug.org/texlive") {
                break;
            }
        }
        if let Some(next) = lines.next()
            && !next.trim().is_empty()
        {
            out.push(next);
        }
    }
    out.join("\n")
}

/// Per-package failure lines in `tlmgr install` stderr, with the cause each
/// one means. The capture is a package name or the path of its container.
static PACKAGE_FAILURES: LazyLock<Vec<(Regex, InstallCause)>> = LazyLock::new(|| {
    let re = |r: &str| Regex::new(r).expect("valid regex");
    vec![
        // `tlmgr.pl` (fixture `install-nosuch`).
        (
            re(r"package (\S+) not present in repository"),
            InstallCause::NotInRepository,
        ),
        // `TLUtils::check_file_and_remove` (fixture `pathrepo-bad`).
        (
            re(r"checksums differ for (\S+?):?$"),
            InstallCause::ChecksumMismatch,
        ),
        (
            re(r"removing (\S+), sizes differ"),
            InstallCause::ChecksumMismatch,
        ),
        // `TLPDB::_install_data`, reporting `TLUtils::unpack`'s reason.
        (
            re(r"consistency checks failed for (\S+)"),
            InstallCause::ChecksumMismatch,
        ),
        (
            re(r"\(check_file_and_remove failed\) for (\S+)"),
            InstallCause::ChecksumMismatch,
        ),
        (
            re(r"\(download_file failed\) for (\S+)"),
            InstallCause::DownloadFailed,
        ),
        // `TLPDB::not_virtual_install_package`, a local repository without
        // the container (fixture `local-good`).
        (
            re(r"cannot find package (\S+?)\.tar\."),
            InstallCause::DownloadFailed,
        ),
    ]
});

/// A package name, or the path of its container (`<url>/archive/NAME.tar.xz`,
/// `NAME.r1234.tar.xz`, `NAME.doc.tar.xz`), as one of `missing`: the longest
/// name the container's stem equals or starts with followed by a dot.
fn package_named<'a>(text: &str, missing: &'a [String]) -> Option<&'a String> {
    let base = text.rsplit(['/', '\\']).next().unwrap_or(text);
    let stem = base.split(".tar.").next().unwrap_or(base);
    missing
        .iter()
        .filter(|p| stem == p.as_str() || stem.starts_with(&format!("{p}.")))
        .max_by_key(|p| p.len())
}

/// The cause that `text` gives for a whole `tlmgr` call, when it names one.
fn whole_cause(text: &str) -> Option<InstallCause> {
    if text.contains("tlmgr itself needs to be updated") {
        Some(InstallCause::TlmgrOutdated)
    } else if text.contains("have permission to change the installation") {
        Some(InstallCause::NoWritePermission)
    } else if TOO_OLD.is_match(text) {
        Some(InstallCause::TexLiveTooOld)
    } else if text.contains("could not get texlive.tlpdb")
        || text.contains("Cannot load TeX Live database")
    {
        Some(InstallCause::DownloadFailed)
    } else {
        None
    }
}

/// The cause of a failed `tlmgr` call that names no package, such as an
/// update.
pub(crate) fn cause_of(code: Option<i32>, stderr: &str) -> InstallCause {
    let text = without_banner(stderr);
    whole_cause(&text)
        .or_else(|| {
            PACKAGE_FAILURES
                .iter()
                .find(|(re, _)| text.lines().any(|l| re.is_match(l)))
                .map(|(_, cause)| *cause)
        })
        .unwrap_or(if code == Some(0) {
            InstallCause::SilentRejection
        } else {
            InstallCause::Other
        })
}

/// Why each of `missing` is still missing after a `tlmgr install` that exited
/// `code` with `stderr`: a line that names a package gives it its cause, and
/// the rest take the cause of the whole call, or a silent rejection when it
/// exited 0, or `Other`. One problem per cause, in the order first seen.
pub(crate) fn classify(
    code: Option<i32>,
    stdout: &str,
    stderr: &str,
    missing: &[String],
) -> Vec<InstallProblem> {
    let text = without_banner(stderr);
    let mut cause_of_pkg: Vec<Option<InstallCause>> = vec![None; missing.len()];
    for line in text.lines() {
        for (re, cause) in PACKAGE_FAILURES.iter() {
            let Some(name) = re.captures(line).and_then(|c| c.get(1)) else {
                continue;
            };
            if let Some(p) = package_named(name.as_str(), missing) {
                let i = missing.iter().position(|m| m == p).expect("from missing");
                cause_of_pkg[i].get_or_insert(*cause);
            }
        }
    }
    let rest = whole_cause(&text).unwrap_or(if code == Some(0) {
        InstallCause::SilentRejection
    } else {
        InstallCause::Other
    });
    let mut problems: Vec<InstallProblem> = Vec::new();
    for (p, cause) in missing.iter().zip(cause_of_pkg) {
        let cause = cause.unwrap_or(rest);
        match problems.iter_mut().find(|pr| pr.cause == cause) {
            Some(pr) => pr.packages.push(p.clone()),
            None => problems.push(InstallProblem::new(vec![p.clone()], cause, code, stderr)),
        }
    }
    let repository = repository_named(stdout, stderr);
    let year = frozen_year(stderr);
    for pr in &mut problems {
        pr.repository = repository.clone();
        pr.frozen_year = year;
    }
    problems
}

/// What [`Tlmgr::info`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct InfoReply {
    /// The requested fields of each package `tlmgr` knows, one row per package.
    pub rows: Vec<Vec<String>>,
    /// The requested names `tlmgr` reported as unknown, in the order requested,
    /// each once.
    pub unknown: Vec<String>,
}

/// What [`Tlmgr::update`] did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
#[non_exhaustive]
pub enum UpdateOutcome {
    /// `tlmgr update` ran; `warning` is a non-fatal `fmtutil` failure.
    Updated { warning: Option<FmtutilWarning> },
    /// The local TeX Live is older than the remote repository; no update ran
    /// and every later one in this process is skipped.
    TexLiveTooOld { local: u32, remote: u32 },
    /// No command ran: `TlmgrUpdate::Never`, or an update already ran in this
    /// process for this distribution.
    Skipped,
}

/// Options for [`Tlmgr::update`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct UpdateOpts {
    /// Update every installed package (`--all`).
    pub all: bool,
    /// Update `tlmgr` itself only (`update --self`); `all` is then ignored.
    /// Without it, `all` adds `--self` too, as R does (not in user mode).
    pub self_only: bool,
    /// Rebuild formats after the update (unless TeX Live is too old).
    pub run_fmtutil: bool,
    /// Delete the `texlive.tlpdb.<hash>` files under `tlpkg` afterwards.
    pub delete_tlpdb: bool,
    pub more_args: Vec<String>,
}

impl Default for UpdateOpts {
    fn default() -> Self {
        Self {
            all: true,
            self_only: false,
            run_fmtutil: true,
            delete_tlpdb: false,
            more_args: Vec::new(),
        }
    }
}

/// [`Tlmgr::path`] direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathAction {
    Add,
    Remove,
}

/// A failed format rebuild. Non-fatal by construction: the package install
/// already succeeded by the time `fmtutil` runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FmtutilWarning {
    pub message: String,
    pub exit_code: Option<i32>,
}

impl std::fmt::Display for FmtutilWarning {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Why a `tlmgr` operation failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TlmgrError {
    #[error("could not run a command: {0}")]
    Io(#[from] io::Error),
    #[error("{}", command_failure(program, args, *code, stderr))]
    Command {
        program: String,
        args: Vec<String>,
        code: Option<i32>,
        stderr: String,
    },
    #[error("local TeX Live ({local}) is older than the remote repository ({remote})")]
    TexLiveTooOld { local: u32, remote: u32 },
    #[error("interrupted")]
    Interrupted,
    /// The installation cannot be changed by this user: a file could not be
    /// created in `dir` (`<root>/tlpkg`, where tlmgr makes the same check).
    #[error(
        "no permission to change the TeX installation: `{}` is not writable",
        dir.display()
    )]
    NotWritable { dir: PathBuf },
    #[error("could not parse the output of `tlmgr {what}`")]
    Unparseable { what: String, output: String },
    /// A failure that is not one process failing, such as an install that
    /// left every package missing.
    #[error("{message}")]
    Failed { message: String },
}

/// The text of [`TlmgrError::Command`]: the command and its status, then the
/// [`stderr_excerpt`] on the following lines when there is one.
fn command_failure(program: &str, args: &[String], code: Option<i32>, stderr: &str) -> String {
    let status = match code {
        Some(c) => format!("exit status {c}"),
        None => "no exit status".to_owned(),
    };
    let head = format!("`{program} {}` failed ({status})", args.join(" "));
    let excerpt = stderr_excerpt(stderr);
    if excerpt.trim().is_empty() {
        head
    } else {
        format!("{head}\n{excerpt}")
    }
}

impl TlmgrError {
    /// The stable code of this error.
    pub fn code(&self) -> ErrorCode {
        ErrorCode::new(match self {
            TlmgrError::Io(_) => "tlmgr.io",
            TlmgrError::Command { .. } => "tlmgr.command_failed",
            TlmgrError::TexLiveTooOld { .. } => "tlmgr.texlive_too_old",
            TlmgrError::Interrupted => "tlmgr.interrupted",
            TlmgrError::Unparseable { .. } => "tlmgr.unparseable",
            TlmgrError::Failed { .. } => "tlmgr.failed",
            TlmgrError::NotWritable { .. } => "tlmgr.not_writable",
        })
    }
}

impl Serialize for TlmgrError {
    /// `code` and `message`, and `details` for a failed command (its program,
    /// arguments, exit status, and [`stderr_excerpt`]) and for the year text.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Command<'a> {
            program: &'a str,
            args: &'a [String],
            exit_code: Option<i32>,
            stderr: String,
        }
        #[derive(Serialize)]
        struct Years {
            local: u32,
            remote: u32,
        }
        let mut s = serializer.serialize_struct("TlmgrError", 3)?;
        s.serialize_field("code", &self.code())?;
        s.serialize_field("message", &self.to_string())?;
        match self {
            TlmgrError::Command {
                program,
                args,
                code,
                stderr,
            } => s.serialize_field(
                "details",
                &Command {
                    program,
                    args,
                    exit_code: *code,
                    stderr: stderr_excerpt(stderr),
                },
            )?,
            TlmgrError::TexLiveTooOld { local, remote } => s.serialize_field(
                "details",
                &Years {
                    local: *local,
                    remote: *remote,
                },
            )?,
            _ => s.skip_field("details")?,
        }
        s.end()
    }
}

/// The `tlmgr` wrapper of one distribution.
pub struct Tlmgr<'a> {
    pub(crate) dist: &'a Distribution,
    pub(crate) cfg: &'a Config,
    pub(crate) x: &'a dyn Exec,
    pub(crate) o: &'a dyn Observer,
    pub(crate) entry: Arc<Entry>,
    pub(crate) windows: bool,
}

impl<'a> Tlmgr<'a> {
    pub fn new(
        dist: &'a Distribution,
        cfg: &'a Config,
        x: &'a dyn Exec,
        o: &'a dyn Observer,
    ) -> Self {
        Self {
            dist,
            cfg,
            x,
            o,
            entry: crate::lock::entry_for(dist),
            windows: cfg!(windows),
        }
    }

    /// Builds the commands in their Windows forms on any platform (tests).
    #[doc(hidden)]
    pub fn for_windows(mut self, windows: bool) -> Self {
        self.windows = windows;
        self
    }
}

/// Whether two distributions share one registry entry (one lock, one set of
/// update flags). For tests.
#[doc(hidden)]
pub fn share_lock(a: &Distribution, b: &Distribution) -> bool {
    Arc::ptr_eq(&crate::lock::entry_for(a), &crate::lock::entry_for(b))
}

/// `tlmgr update` reports this when the local TeX Live is a release behind
/// the remote repository (R `check_tl_version`).
static TOO_OLD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"Local TeX Live \((\d+)\) is older than remote repository \((\d+)\)")
        .expect("valid regex")
});

/// The line `tlmgr info` prints for a package it does not know: `package X not
/// locally!` with `--only-installed`, `package X not found neither locally nor
/// remote!` without it. The program-name prefix (`tlmgr:`, `tlmgr.pl:`, or a full
/// path) is not part of the match, because a launcher can change it.
static UNKNOWN_PACKAGE_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|\s)package (\S+) not (?:locally|found neither locally nor remote)!$")
        .expect("valid regex")
});

/// The requested names that `stderr` reports as unknown. Names compare as whole
/// strings, never as patterns or substrings; lines of any other kind are ignored.
fn unknown_among(stderr: &str, requested: &BTreeSet<&str>) -> BTreeSet<String> {
    stderr
        .lines()
        .filter_map(|l| UNKNOWN_PACKAGE_LINE.captures(l))
        .filter_map(|c| c.get(1).map(|m| m.as_str()))
        .filter(|name| requested.contains(name))
        .map(str::to_owned)
        .collect()
}

/// A `texlive.tlpdb.<md5>` copy under `tlpkg` (R `delete_tlpdb_files`).
static HASHED_TLPDB: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^texlive[.]tlpdb.*[.][0-9a-f]{32}$").expect("valid regex"));

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| (*a).to_owned()).collect()
}

fn arg_strings(spec: &CommandSpec) -> Vec<String> {
    spec.args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

fn dedup(pkgs: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    pkgs.iter()
        .filter(|p| seen.insert((*p).clone()))
        .cloned()
        .collect()
}

/// Quarto 1's message (`fmtutilFailureMessage`, `texlive.ts` at `v1.12.3`).
fn fmtutil_warning(code: Option<i32>, stderr: &str, cause: Option<&io::Error>) -> FmtutilWarning {
    let what = match (code, cause) {
        (Some(c), _) => format!("exited {c}"),
        (None, Some(e)) => format!("could not run: {e}"),
        (None, None) => "was terminated by a signal".to_owned(),
    };
    let stderr = stderr.trim();
    let detail = if stderr.is_empty() {
        String::new()
    } else {
        format!("\n{stderr}")
    };
    FmtutilWarning {
        message: format!(
            "Failed to rebuild format tree (`fmtutil-sys --all` {what}). This is non-fatal \u{2014} package installation will continue.{detail}"
        ),
        exit_code: code,
    }
}

/// One `tlmgr install` call: its exit status and stderr.
struct InstallRun {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl InstallRun {
    /// Whether the install exited 0. Quarto 1 also accepts 255, but that is
    /// Perl's `die` (the outdated-`tlmgr` text is one), never a success.
    fn accepted(&self) -> bool {
        self.code == Some(0)
    }

    /// Exit status 2: no retry can help.
    fn is_final(&self) -> bool {
        self.code == Some(2)
    }
}

/// Whether a `tlmgr` option names the repository: tlmgr's
/// `location|repository|repo`, with one or two dashes, the value attached by
/// `=` or in the next argument.
fn names_repository(opt: &str) -> bool {
    let name = opt.trim_start_matches('-');
    let name = name.split('=').next().unwrap_or(name);
    opt.starts_with('-') && matches!(name, "location" | "repository" | "repo")
}

/// The arguments of `tlmgr update` for `opts`, after the global options.
fn update_args(opts: &UpdateOpts, usermode: bool) -> Vec<String> {
    let mut args = vec!["update".to_owned()];
    if opts.self_only {
        args.push("--self".to_owned());
    } else if opts.all {
        args.push("--all".to_owned());
        if !usermode {
            args.push("--self".to_owned());
        }
    }
    args.extend(opts.more_args.iter().cloned());
    args
}

/// Single-quotes a string for `sh`.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Escapes a string for an AppleScript string literal.
fn applescript_escape(s: &str) -> String {
    s.replace('\\', r"\\").replace('"', "\\\"")
}

impl Tlmgr<'_> {
    // ---------- plumbing ----------

    fn lock(&self) -> Result<InstallGuard<'_>, TlmgrError> {
        self.entry
            .acquire(self.x)
            .map_err(|_| TlmgrError::Interrupted)
    }

    fn program(&self, name: &str) -> CommandSpec {
        let path = std::env::var_os("PATH");
        self.dist.command_for(name, self.windows, path.as_deref())
    }

    /// The modification time and size of `<root>/tlpkg/texlive.tlpdb`.
    fn tlpdb_stamp(&self) -> Option<TlpdbStamp> {
        let meta = fs::metadata(self.dist.tlpkg_dir()?.join("texlive.tlpdb")).ok()?;
        Some((meta.modified().ok()?, meta.len()))
    }

    /// The distribution's flags, cleared first when `texlive.tlpdb` changed
    /// since they were written: another process, or a reinstall, changed the
    /// tree, so an earlier update or year check no longer holds.
    fn flags(&self) -> Flags {
        let now = self.tlpdb_stamp();
        let mut out = Flags::default();
        self.entry.update_flags(|f| {
            if f.tlpdb.is_some() && f.tlpdb != now {
                *f = Flags {
                    tlpdb: now,
                    ..Flags::default()
                };
            }
            out = *f;
        });
        out
    }

    /// Changes the flags and records the `texlive.tlpdb` they describe.
    fn set_flags(&self, change: impl FnOnce(&mut Flags)) {
        let now = self.tlpdb_stamp();
        self.entry.update_flags(|f| {
            change(f);
            f.tlpdb = now;
        });
    }

    /// Whether `tlmgr` skips its own writability check for this
    /// configuration: in user mode and in a dry run (`check_on_writable` in
    /// `tlmgr.pl`). Getopt::Long takes one or two dashes, and `-n` is
    /// `--dry-run`.
    fn skips_writable_check(&self) -> bool {
        self.cfg.usermode
            || self.cfg.tlmgr_opts.iter().any(|o| {
                let name = o.trim_start_matches('-');
                let name = name.split('=').next().unwrap_or(name);
                o.starts_with('-') && matches!(name, "usermode" | "user-mode" | "dry-run" | "n")
            })
    }

    /// The pre-flight before anything that changes the installation: a file
    /// can be created in `<root>/tlpkg` ([`crate::detect::dir_writable`]), or
    /// [`TlmgrError::NotWritable`]. Skipped where tlmgr skips its own check,
    /// and when the tree has no `tlpkg` to probe
    /// ([`Distribution::tlpkg_dir`]).
    pub fn check_writable(&self) -> Result<(), TlmgrError> {
        if self.skips_writable_check() {
            return Ok(());
        }
        match self.dist.tlpkg_dir() {
            Some(dir) if !crate::detect::dir_writable(&dir) => Err(TlmgrError::NotWritable { dir }),
            _ => Ok(()),
        }
    }

    /// `tlmgr` with the configured global options in front of `args`:
    /// `--usermode`, then `--repository` for [`Config::repository`], then
    /// [`Config::tlmgr_opts`].
    ///
    /// The repository applies to this call only; the saved `tlmgr option
    /// repository` never changes. It is left out where `tlmgr_opts` already
    /// names a repository (the more specific setting wins), and for the
    /// `option` action, which reads and writes the saved setting itself.
    fn tlmgr_spec(&self, args: &[String], changes_installation: bool) -> CommandSpec {
        let mut spec = self.program("tlmgr");
        if self.cfg.usermode {
            spec.args.push("--usermode".into());
        }
        if let Some(url) = &self.cfg.repository
            && !self.cfg.tlmgr_opts.iter().any(|o| names_repository(o))
            && args.first().map(String::as_str) != Some("option")
        {
            spec.args.push("--repository".into());
            spec.args.push(url.into());
        }
        spec.args.extend(self.cfg.tlmgr_opts.iter().map(Into::into));
        spec.args.extend(args.iter().map(Into::into));
        spec.changes_installation = changes_installation;
        spec
    }

    /// Runs one command under the cancellation rule: after any `Err` or
    /// non-zero exit, and after any command that changes the installation,
    /// `interrupted()` is tested first and wins.
    fn exec(&self, spec: &CommandSpec) -> Result<Output, TlmgrError> {
        let result = self.x.run(spec);
        if spec.changes_installation {
            // Our own change to the tree is not a reason to forget the flags.
            let now = self.tlpdb_stamp();
            self.entry.update_flags(|f| f.tlpdb = now);
        }
        let failed = !matches!(&result, Ok(out) if out.status.success());
        if (failed || spec.changes_installation) && self.x.interrupted() {
            return Err(TlmgrError::Interrupted);
        }
        result.map_err(TlmgrError::Io)
    }

    fn command_error(spec: &CommandSpec, out: &Output) -> TlmgrError {
        TlmgrError::Command {
            program: spec
                .program
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            args: arg_strings(spec),
            code: out.status.code(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    /// Runs `tlmgr args` and turns a non-zero exit into an error.
    fn checked(&self, args: &[String], changes_installation: bool) -> Result<Output, TlmgrError> {
        let spec = self.tlmgr_spec(args, changes_installation);
        let out = self.exec(&spec)?;
        if out.status.success() {
            Ok(out)
        } else {
            Err(Self::command_error(&spec, &out))
        }
    }

    fn emit(&self, e: Event) {
        self.o.event(&e);
    }

    /// Reads the year text (`Local TeX Live (L) is older than remote
    /// repository (R)`) from any `tlmgr` output, and when present records it,
    /// so every later update in this process is skipped.
    fn note_too_old(&self, text: &str) -> Option<(u32, u32)> {
        let years = TOO_OLD
            .captures(text)
            .and_then(|c| Some((c[1].parse::<u32>().ok()?, c[2].parse::<u32>().ok()?)))?;
        self.set_flags(|f| f.too_old = Some(years));
        Some(years)
    }

    // ---------- read-only ----------

    /// `tlmgr --version`: the TeX Live year and the `tlmgr` date.
    pub fn version(&self) -> Result<TlVersion, TlmgrError> {
        let out = self.checked(&strings(&["--version"]), false)?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        parse_tl_version(&text).ok_or(TlmgrError::Unparseable {
            what: "--version".to_owned(),
            output: text,
        })
    }

    /// The packages that contain a file matching `term`, in `tlmgr`'s order.
    ///
    /// A [`SearchTerm::Package`] names its package already and runs nothing.
    pub fn search_file(&self, term: &SearchTerm) -> Result<Vec<String>, TlmgrError> {
        // `search --global` rewrites `tlpkg/texlive.tlpdb.main.*`, so it runs
        // under the lock like any other change to the tree.
        let guard = self.lock()?;
        self.search_file_locked(&guard, term)
    }

    /// [`Tlmgr::search_file`] under a lock already held.
    fn search_file_locked(
        &self,
        _guard: &InstallGuard<'_>,
        term: &SearchTerm,
    ) -> Result<Vec<String>, TlmgrError> {
        self.emit(Event::Searching { term: term.clone() });
        let result = self.search_file_quietly(term);
        if let Err(e) = &result
            && !matches!(e, TlmgrError::Interrupted)
        {
            self.emit(Event::SearchFailed {
                term: term.clone(),
                message: e.to_string(),
            });
        }
        result
    }

    /// [`Tlmgr::search_file`] without its events.
    fn search_file_quietly(&self, term: &SearchTerm) -> Result<Vec<String>, TlmgrError> {
        let file = match term {
            SearchTerm::Package(name) => return Ok(vec![name.clone()]),
            SearchTerm::File(file) => file,
        };
        let spec = self.tlmgr_spec(&strings(&["search", "--file", "--global", file]), false);
        let out = self.exec(&spec)?;
        if !out.status.success() {
            if let Some((local, remote)) = self.note_too_old(&String::from_utf8_lossy(&out.stderr))
            {
                return Err(TlmgrError::TexLiveTooOld { local, remote });
            }
            return Err(Self::command_error(&spec, &out));
        }
        let text = String::from_utf8_lossy(&out.stdout);
        // The term is a regular expression anchored at the end of the path
        // (R: `grep(paste0('/', x, '$'), l)`, so `/mf` does not match `mfplain`).
        let matcher = Regex::new(&format!("(?:{file})$")).ok();
        let hits = |line: &str| match &matcher {
            Some(re) => re.is_match(line),
            None => line.ends_with(file.as_str()),
        };
        let mut found: Vec<String> = Vec::new();
        let mut current: Option<String> = None;
        for line in text.lines() {
            let is_package =
                !line.starts_with(char::is_whitespace) && line.ends_with(':') && line.len() > 1;
            if is_package {
                // `metafont.x86_64-darwin`: the part after the dot is the platform.
                let name = line.trim_end_matches(':');
                current = Some(name.split('.').next().unwrap_or(name).to_owned());
            } else if let Some(pkg) = &current
                && hits(line.trim_end())
            {
                if !found.contains(pkg) {
                    found.push(pkg.clone());
                }
                current = None;
            }
        }
        Ok(found)
    }

    /// `tlmgr info --list`: the requested `fields` of each package, one row per
    /// output line, and the requested names `tlmgr` reports as unknown. An
    /// unknown package does not fail the call; it is listed in
    /// [`InfoReply::unknown`] and has no row. Any other failure is an error.
    pub fn info(
        &self,
        pkgs: &[String],
        fields: &[&str],
        only_installed: bool,
    ) -> Result<InfoReply, TlmgrError> {
        // Not while an install changes what it reports.
        let guard = self.lock()?;
        self.info_locked(&guard, pkgs, fields, only_installed)
    }

    /// [`Tlmgr::info`] under a lock already held: `std`'s mutex is not
    /// re-entrant, so `install` calls this, never `info`.
    fn info_locked(
        &self,
        _guard: &InstallGuard<'_>,
        pkgs: &[String],
        fields: &[&str],
        only_installed: bool,
    ) -> Result<InfoReply, TlmgrError> {
        let mut args = strings(&["info", "--list"]);
        if only_installed {
            args.push("--only-installed".to_owned());
        }
        args.push("--data".to_owned());
        args.push(fields.join(","));
        args.extend(pkgs.iter().cloned());
        let spec = self.tlmgr_spec(&args, false);
        let out = self.exec(&spec)?;
        let rows: Vec<Vec<String>> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| l.split(',').map(str::to_owned).collect())
            .collect();
        if out.status.success() {
            return Ok(InfoReply {
                rows,
                unknown: Vec::new(),
            });
        }
        // `tlmgr info` exits 1 when a requested package is unknown, and still
        // lists the known ones. Its status is a bitmask (2 is an error), and a
        // `tldie` also exits 1, so the status alone proves nothing: the reply
        // means "unknown" only when it is exactly 1 and the listed rows plus the
        // names stderr reports as unknown account for every requested name.
        // Anything else is a real failure.
        let requested: BTreeSet<&str> = pkgs.iter().map(String::as_str).collect();
        let unknown = unknown_among(&String::from_utf8_lossy(&out.stderr), &requested);
        if out.status.code() == Some(1)
            && !unknown.is_empty()
            && rows.len() + unknown.len() >= requested.len()
        {
            let unknown = dedup(pkgs)
                .into_iter()
                .filter(|p| unknown.contains(p))
                .collect();
            return Ok(InfoReply { rows, unknown });
        }
        Err(Self::command_error(&spec, &out))
    }

    /// The repository `tlmgr` uses (`tlmgr option repository`).
    pub fn repository(&self) -> Result<String, TlmgrError> {
        let out = self.checked(&strings(&["option", "repository"]), false)?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.lines()
            .find(|l| l.contains("(repository):"))
            .or_else(|| text.lines().rfind(|l| !l.trim().is_empty()))
            .and_then(|l| l.rsplit_once(": ").map(|(_, url)| url.trim().to_owned()))
            .filter(|url| !url.is_empty())
            .ok_or(TlmgrError::Unparseable {
                what: "option repository".to_owned(),
                output: text,
            })
    }

    /// The installed ones among `pkgs` (R `check_installed`).
    fn installed_among(
        &self,
        guard: &InstallGuard<'_>,
        pkgs: &[String],
    ) -> Result<BTreeSet<String>, TlmgrError> {
        if pkgs.is_empty() {
            return Ok(BTreeSet::new());
        }
        Ok(self
            .info_locked(guard, pkgs, &["name"], true)?
            .rows
            .into_iter()
            .filter_map(|row| row.into_iter().next())
            .collect())
    }

    /// Whether `pkg` is installed. A package `tlmgr` does not know is not
    /// installed; any other failure to find out is the error.
    pub fn is_installed(&self, pkg: &str) -> Result<bool, TlmgrError> {
        let guard = self.lock()?;
        Ok(self
            .installed_among(&guard, &[pkg.to_owned()])?
            .contains(pkg))
    }

    /// The packages a LaTeX log asks for (R `parse_packages`): file searches
    /// run through `tlmgr search`. A search that fails is skipped while
    /// another finds a package, so the caller still sees those; when none
    /// finds one, the first failure is the error (`TexLiveTooOld` before any
    /// other). An interruption is always an error.
    pub fn packages_for_log(
        &self,
        log: &str,
        missfont: Option<&str>,
    ) -> Result<Vec<String>, TlmgrError> {
        let mut pkgs: Vec<String> = Vec::new();
        let mut failure: Option<TlmgrError> = None;
        for term in missing_packages(log, missfont) {
            match self.search_file(&term) {
                Ok(found) => {
                    for p in found {
                        if !pkgs.contains(&p) {
                            pkgs.push(p);
                        }
                    }
                }
                Err(TlmgrError::Interrupted) => return Err(TlmgrError::Interrupted),
                Err(e) => {
                    let too_old = matches!(e, TlmgrError::TexLiveTooOld { .. });
                    if failure.is_none() || too_old {
                        failure = Some(e);
                    }
                }
            }
        }
        match failure {
            Some(e) if pkgs.is_empty() => Err(e),
            _ => Ok(pkgs),
        }
    }

    /// [`Tlmgr::packages_for_log`] then [`Tlmgr::install`] (R `parse_install`).
    pub fn install_for_log(
        &self,
        log: &str,
        missfont: Option<&str>,
    ) -> Result<InstallOutcome, TlmgrError> {
        let pkgs = self.packages_for_log(log, missfont)?;
        self.install(&pkgs)
    }

    /// The escape hatch: `tlmgr args` with the caller's classification of
    /// whether the command changes the installation. It takes no lock and does
    /// not check the exit status.
    pub fn run(&self, args: &[&str], changes_installation: bool) -> Result<Output, TlmgrError> {
        self.exec(&self.tlmgr_spec(&strings(args), changes_installation))
    }

    // ---------- install ----------

    /// Installs `pkgs` in one `tlmgr install` call (design section 3.2).
    ///
    /// Under the install lock: packages already present are left alone (and
    /// when all are present nothing runs). When `tlmgr_update` is `Auto` and
    /// some requested package is already installed, `tlmgr update` runs first
    /// (at most once per distribution per process). Exit status 0 is
    /// accepted; exit status 2 is final; any other status, or a package
    /// still missing, runs `update --self` and installs again once. The compile reruns its engine
    /// when at least one package landed. `tlmgr path add` is never run. Fails with
    /// [`TlmgrError::TexLiveTooOld`] when packages stay missing and the
    /// distribution is known to be a release behind the repository.
    pub fn install(&self, pkgs: &[String]) -> Result<InstallOutcome, TlmgrError> {
        let pkgs = dedup(pkgs);
        if pkgs.is_empty() {
            return Ok(InstallOutcome::default());
        }
        let guard = self.lock()?;
        self.install_locked(&guard, &pkgs)
    }

    fn install_locked(
        &self,
        guard: &InstallGuard<'_>,
        pkgs: &[String],
    ) -> Result<InstallOutcome, TlmgrError> {
        use crate::config::TlmgrUpdate;

        let mut out = InstallOutcome::default();
        // Under the lock: another thread may have installed these already.
        let before = self.installed_among(guard, pkgs)?;
        let (present, missing): (Vec<String>, Vec<String>) =
            pkgs.iter().cloned().partition(|p| before.contains(p));
        out.already_present = present;
        if missing.is_empty() {
            return Ok(out);
        }
        self.check_writable()?;

        if self.cfg.tlmgr_update == TlmgrUpdate::Auto && !out.already_present.is_empty() {
            self.update_for_install(guard, &UpdateOpts::default(), true, &mut out)?;
        }

        for (i, name) in missing.iter().enumerate() {
            self.emit(Event::InstallingPackage {
                name: name.clone(),
                index: i + 1,
                of: missing.len(),
            });
        }
        let mut last = self.install_command(pkgs)?;
        // With the year text, the retry's `update --self` cannot help; the
        // recorded flag makes it skip.
        self.note_too_old(&last.stderr);
        let mut now = self.installed_among(guard, pkgs)?;
        self.announce(&before, &now);

        let incomplete = |now: &BTreeSet<String>| pkgs.iter().any(|p| !now.contains(p));
        // Exit 2 (`$F_ERROR`) is final: tlmgr refused, as for a tree it
        // cannot write, and `update --self` cannot change that.
        if !last.is_final() && (!last.accepted() || incomplete(&now)) {
            let retry = UpdateOpts {
                all: false,
                self_only: true,
                ..UpdateOpts::default()
            };
            if self.update_for_install(guard, &retry, false, &mut out)? {
                last = self.install_command(pkgs)?;
                let after = self.installed_among(guard, pkgs)?;
                self.announce(&now, &after);
                now = after;
            }
        }

        out.installed = missing
            .iter()
            .filter(|p| now.contains(*p))
            .cloned()
            .collect();
        out.failed = missing
            .iter()
            .filter(|p| !now.contains(*p))
            .cloned()
            .collect();
        out.problems = if out.failed.is_empty() {
            Vec::new()
        } else {
            classify(last.code, &last.stdout, &last.stderr, &out.failed)
        };
        for p in &out.problems {
            self.emit(Event::InstallFailed {
                names: p.packages.clone(),
                cause: p.cause,
            });
        }
        if !out.failed.is_empty()
            && let Some((local, remote)) = self.flags().too_old
        {
            return Err(TlmgrError::TexLiveTooOld { local, remote });
        }
        Ok(out)
    }

    /// `tlmgr install pkgs`: its exit status and output.
    fn install_command(&self, pkgs: &[String]) -> Result<InstallRun, TlmgrError> {
        let mut args = vec!["install".to_owned()];
        args.extend(pkgs.iter().cloned());
        let out = self.exec(&self.tlmgr_spec(&args, true))?;
        Ok(InstallRun {
            code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }

    fn announce(&self, before: &BTreeSet<String>, after: &BTreeSet<String>) {
        let names: Vec<String> = after.difference(before).cloned().collect();
        if !names.is_empty() {
            self.emit(Event::PackagesInstalled { names });
        }
    }

    /// The update an install runs. Returns whether the install should run
    /// again afterwards: the update ran (even if it failed), not when it was
    /// skipped or TeX Live is too old, where a second install cannot help.
    fn update_for_install(
        &self,
        guard: &InstallGuard<'_>,
        opts: &UpdateOpts,
        once: bool,
        out: &mut InstallOutcome,
    ) -> Result<bool, TlmgrError> {
        match self.update_locked(guard, opts, once) {
            Ok(UpdateOutcome::Updated { warning }) => {
                out.warnings.extend(warning);
                Ok(true)
            }
            Ok(_) => Ok(false),
            Err(TlmgrError::Interrupted) => Err(TlmgrError::Interrupted),
            // R ignores a failed update and installs anyway; the failure is
            // kept, for when the install fails too.
            Err(e) => {
                let (code, stderr) = match &e {
                    TlmgrError::Command { code, stderr, .. } => (*code, stderr.clone()),
                    other => (None, other.to_string()),
                };
                out.update_warnings.push(UpdateWarning::new(
                    update_args(opts, self.cfg.usermode),
                    cause_of(code, &stderr),
                    code,
                    &stderr,
                ));
                Ok(true)
            }
        }
    }

    // ---------- update ----------

    /// `tlmgr update`, lazily: skipped with `TlmgrUpdate::Never`, after an
    /// update already ran for this distribution in this process, and once
    /// TeX Live is known to be older than the repository.
    pub fn update(&self, opts: UpdateOpts) -> Result<UpdateOutcome, TlmgrError> {
        let guard = self.lock()?;
        self.update_locked(&guard, &opts, true)
    }

    fn update_locked(
        &self,
        guard: &InstallGuard<'_>,
        opts: &UpdateOpts,
        once: bool,
    ) -> Result<UpdateOutcome, TlmgrError> {
        use crate::config::TlmgrUpdate;

        if self.cfg.tlmgr_update == TlmgrUpdate::Never {
            return Ok(UpdateOutcome::Skipped);
        }
        let flags = self.flags();
        if let Some((local, remote)) = flags.too_old {
            return Ok(UpdateOutcome::TexLiveTooOld { local, remote });
        }
        if once && flags.update_done {
            return Ok(UpdateOutcome::Skipped);
        }

        let args = update_args(opts, self.cfg.usermode);
        if args.iter().any(|a| a == "--self") {
            self.emit(Event::UpdatingTlmgr);
        }
        if args.iter().any(|a| a == "--all") {
            self.emit(Event::UpdatingPackages);
        }

        let spec = self.tlmgr_spec(&args, true);
        let out = self.exec(&spec)?;
        // Only a successful update counts: a failed one runs again next time.
        if out.status.success() {
            self.set_flags(|f| f.update_done = true);
        }

        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let outcome = if let Some((local, remote)) = self.note_too_old(&text) {
            UpdateOutcome::TexLiveTooOld { local, remote }
        } else if !out.status.success() {
            return Err(Self::command_error(&spec, &out));
        } else {
            let warning = if opts.run_fmtutil {
                self.fmtutil_locked(guard)?
            } else {
                None
            };
            UpdateOutcome::Updated { warning }
        };
        if opts.delete_tlpdb || self.cfg.delete_tlpdb {
            self.delete_tlpdb_files();
        }
        Ok(outcome)
    }

    fn delete_tlpdb_files(&self) {
        let Some(root) = &self.dist.root else { return };
        let Ok(entries) = fs::read_dir(root.join("tlpkg")) else {
            return;
        };
        for entry in entries.flatten() {
            if HASHED_TLPDB.is_match(&entry.file_name().to_string_lossy()) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    // ---------- fmtutil ----------

    /// Rebuilds the formats (`fmtutil --sys --all`). A failure is a warning,
    /// never an error: the packages are already installed by then.
    pub fn fmtutil(&self) -> Result<(), FmtutilWarning> {
        let interrupted = |what: &str| FmtutilWarning {
            message: format!("Format rebuild {what}: the render was cancelled. This is non-fatal."),
            exit_code: None,
        };
        let guard = self.lock().map_err(|_| interrupted("skipped"))?;
        match self.fmtutil_locked(&guard) {
            Ok(None) => Ok(()),
            Ok(Some(w)) => Err(w),
            Err(_) => Err(interrupted("stopped")),
        }
    }

    fn fmtutil_locked(
        &self,
        _guard: &InstallGuard<'_>,
    ) -> Result<Option<FmtutilWarning>, TlmgrError> {
        let mut spec = self.program("fmtutil");
        if spec.args.is_empty() {
            spec.args
                .push(if self.cfg.usermode { "--user" } else { "--sys" }.into());
            spec.args.push("--all".into());
        }
        spec.changes_installation = true;
        self.emit(Event::RebuildingFormats);
        let result = self.x.run(&spec);
        if self.x.interrupted() {
            return Err(TlmgrError::Interrupted);
        }
        Ok(match result {
            Ok(out) if out.status.success() => None,
            Ok(out) => Some(fmtutil_warning(
                out.status.code(),
                &String::from_utf8_lossy(&out.stderr),
                None,
            )),
            Err(e) => Some(fmtutil_warning(None, "", Some(&e))),
        })
    }

    // ---------- other installation changes ----------

    pub fn remove(&self, pkgs: &[String]) -> Result<(), TlmgrError> {
        let pkgs = dedup(pkgs);
        if pkgs.is_empty() {
            return Ok(());
        }
        let _guard = self.lock()?;
        let mut args = vec!["remove".to_owned()];
        args.extend(pkgs);
        self.checked(&args, true).map(drop)
    }

    /// Adds or removes the TeX Live binaries on the system `PATH`. On macOS,
    /// where `/usr/local/bin` is not writable, this writes
    /// `/etc/paths.d/TinyTeX` instead (the way R does).
    pub fn path(&self, action: PathAction) -> Result<(), TlmgrError> {
        let file = Path::new("/etc/paths.d/TinyTeX");
        let paths_d = cfg!(target_os = "macos") && paths_d_needed();
        self.path_with(action, paths_d.then_some(file))
    }

    #[doc(hidden)]
    pub fn path_with(
        &self,
        action: PathAction,
        paths_d_file: Option<&Path>,
    ) -> Result<(), TlmgrError> {
        let _guard = self.lock()?;
        let Some(file) = paths_d_file else {
            let verb = match action {
                PathAction::Add => "add",
                PathAction::Remove => "remove",
            };
            return self.checked(&strings(&["path", verb]), true).map(drop);
        };
        let file_text = file.to_string_lossy().into_owned();
        let shell = match action {
            PathAction::Add => {
                let dir = self.dist.bin_dir.to_string_lossy().into_owned();
                let current = fs::read_to_string(file).unwrap_or_default();
                if current.lines().collect::<Vec<_>>() == [dir.as_str()] {
                    return Ok(());
                }
                format!("echo {} > {}", sh_quote(&dir), sh_quote(&file_text))
            }
            PathAction::Remove => format!("rm -f {}", sh_quote(&file_text)),
        };
        let mut spec = CommandSpec::new("osascript");
        spec.args = vec![
            "-e".into(),
            format!(
                "do shell script \"{}\" with administrator privileges",
                applescript_escape(&shell)
            )
            .into(),
        ];
        spec.changes_installation = true;
        let out = self.exec(&spec)?;
        if out.status.success() {
            Ok(())
        } else {
            Err(Self::command_error(&spec, &out))
        }
    }

    /// Points `tlmgr` at `url` (`tlmgr option repository`).
    pub fn set_repository(&self, url: &str) -> Result<(), TlmgrError> {
        let _guard = self.lock()?;
        self.checked(&strings(&["option", "repository", url]), true)?;
        // What an update found was about the old repository.
        self.set_flags(|f| {
            f.update_done = false;
            f.too_old = None;
        });
        Ok(())
    }
}

/// Whether `/usr/local/bin` is unwritable, so `path` must use `/etc/paths.d`
/// (R `use_paths_d`). Probes by creating a file, which is all `access(2)`
/// would tell, without `unsafe`.
fn paths_d_needed() -> bool {
    let probe = Path::new("/usr/local/bin/.tinytex-write-probe");
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(probe);
            false
        }
        Err(e) => e.kind() != io::ErrorKind::AlreadyExists,
    }
}
