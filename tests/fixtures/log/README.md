# Log fixtures

`expl3-aborted.log` is copied from Quarto 1 (`tests/unit/latexmk/expl3-aborted.log`
at `v1.12.3`, quarto-dev/quarto#7417), MIT, Copyright (c) Posit Software, PBC.

The other fixtures are written for this crate from the shape of real TeX logs.

## Captured logs (2026-11-25)

`engine-missing-package.log`, `engine-clean.log`, `engine-rerun.log`, and
`bibtex-missing-style.blg` are whole logs from real runs of `pdflatex
-interaction=nonstopmode` and `bibtex` (TeX Live 2025, TinyTeX, macOS 27, BibTeX
0.99d), run in a disposable copy of the tree with a cleared environment. The
only edit is that the copy's root path is replaced by `/texlive`. The documents:

- `engine-missing-package.log`: `\usepackage{pgfplots}` with no `pgfplots`
  installed; the engine exits 1.
- `engine-clean.log`: an empty `article`, second pass (the first pass logs
  `No file doc.aux.`, which asks for a rerun); exits 0, and its `Output written`
  line carries the byte count.
- `engine-rerun.log`: an `article` with a `\label` and a `\ref`, first pass;
  exits 0 and warns `Label(s) may have changed`.
- `bibtex-missing-style.blg`: `\bibliographystyle{agsm}` with no `agsm.bst`
  installed; BibTeX exits 2.
