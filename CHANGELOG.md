# Changelog

## Unreleased

The first tag is a `0.x` pre-release. The API is not frozen: the first
consumers may find problems, which are fixed here and tagged.

Contents: log parsing, `Exec` and `Observer`, distribution detection, `tlmgr`,
and the compile driver with its engines, cleanup and output placement, and
the `tinytex` command-line binary (`cli` feature): `compile`, `detect`,
`tlmgr` and `log`, with a versioned JSON contract.

### Fixed

- `missing_packages` no longer reports a loaded tikz library when the log has some other tikz error, and no longer reports `l3backend` for an ordinary undefined control sequence. Both narrow the upstream R behavior: the tikz matcher reads the library the error names, and the `l3backend` matcher needs an L3 internal name (`\__`, `\@@_`) in the error's context.
- `Tlmgr::install` no longer fails when none of the requested packages is installed. The
  installed-check, `tlmgr info --only-installed`, exits 1 with no output for an unknown
  package, and `Tlmgr::info` treated that as a command failure although its documentation
  says an unknown package only leaves its row out. `info` now returns an empty list when
  `tlmgr` says only that the packages are unknown, and still returns an error for any other
  complaint. The mocked `tlmgr` in the tests now answers like the real one, which is why the
  install tests had not caught this. This rule is provisional: it accepts only three known
  stderr sentences, so a locale warning defeats it. The 0.2.0 release replaces it with a typed
  `info` result that reports "unknown" only on positive evidence (exit status 1, empty stdout,
  and every requested name in a `package NAME not locally!` line), and rewrites this entry.
