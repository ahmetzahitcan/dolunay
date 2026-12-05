# Dolunay specification documents

**Status: drafts only.** A document here is authoritative once it is approved
and its status line says so.

| Document | Status |
|---|---|
| [`EXECUTION-MODEL.md`](EXECUTION-MODEL.md) | draft — warp program order, paths, lockstep, memory axioms |

The machine is specified by the ratified RISC-V specifications plus the
documents in this directory. They cover more than the ISA, each with exact
encodings or rules:

- **ISA:** the custom instructions, the custom CSRs, and every exemption from,
  or restriction of, the standard (which extensions the core implements, what
  is unsupported, what is illegal).
- **Execution model:** paths and what lockstep means, the order in which
  paths and warps execute — cooperative switching within a warp and the
  `yield` guarantee — reconvergence, and the atomicity of each instruction of a
  warp.
- **Memory and synchronisation:** the scratchpad, DMA, barriers and their
  memory ordering, as the variant settles.
- **Valid kernels:** what makes a kernel valid, and the output descriptor it
  supplies.

The spec states what software may rely on, and leaves nothing to the
implementation's choice (`../CONTRACT.md` §1).

## Terminology

Every document here uses these words with these meanings only:

| Term | Meaning |
|---|---|
| **TBD** | Not written yet, but will be. A gap in the spec, never a freedom for the implementation. |
| **illegal** | Software must not do it, and a kernel that does is not valid. The spec promises nothing about what follows unless it says so explicitly. The model reports what it can detect (for example `deadlock`, `../CONTRACT.md` §1). |

Not used: *unspecified* (Dolunay leaves no behaviour to the implementation's
choice), *implementation-defined* (in C it means one documented choice, which
is too narrow), *undefined* (suggests anything may happen), *reserved* (in
RISC-V it suggests a future use, and Dolunay does not aim for forward
compatibility).

Until a document here is approved, no custom instruction or CSR is specified,
and any in the model's code is a labelled placeholder. Exemptions already
decided, to be written into the first ISA document: floating point with static
rounding only, no A or Zalrsc, every
instruction 32 bits wide, with no C extension, and no traps.

`../../control_unit/control_unit.csv` is the RTL's decoder input and may be used
as a cheatsheet of what the previous variant decoded; it is not a source for
these documents. Writing or changing anything here is a specification change and
needs the maintainer's approval first (`../AGENTS.md` §5).
