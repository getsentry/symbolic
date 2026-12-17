# Variables fixture

`variables.cpp` builds two ELF/DWARF 5, x86-64 fixtures in this directory, asserted by
`test_elf_variables` and `test_elf_variables_opt` in `symbolic-debuginfo/tests/test_objects.rs`:

- `variables` (`-O0`): types and variable kinds with whole-function stack locations.
- `variables_opt` (`-O2`): registers, sub-function ranges, and multi-range location lists.

`variables.cpp` is meant to grow along with symbolic's variable support.

Run both tests without rebuilding:

```sh
cargo test -p symbolic-debuginfo --test test_objects test_elf_variables
```

## Rebuilding

If you change `variables.cpp`, rebuild from *this* directory — it rewrites both binaries next to
the source:

```sh
docker run --rm --platform linux/amd64 -v "$PWD:/fixture" -w /fixture gcc:14.4.0 ./build.sh
```

The snapshots record absolute addresses and line records, so changes to the source can shift other
functions' addresses. Refresh both from the repository root, review the diff, and commit the
rebuilt binaries together with their snapshots:

```sh
cargo insta test -p symbolic-debuginfo --test test_objects --accept -- test_elf_variables
```

## The -O2 build

The optimized fixture relies on the scaffolding in `variables.cpp`: `NOINLINE` keeps functions from
disappearing into their callers, the `volatile` global provides opaque inputs, and `USE(x)` pins
values to general-purpose registers rather than allowing GCC to describe them as computed
expressions (`DW_OP_stack_value`), which symbolic currently drops. `USE_F(x)` does the same for
floating-point values in SSE registers. `stack_home` instead uses a `volatile` local to keep a
frame-base location even at `-O2`. The type-oriented functions carry no variable-liveness
scaffolding, so their variables mostly vanish at `-O2` by design.

When extending location coverage, use an *external* call to force values to move from
call-clobbered to callee-saved registers (`rand()` in `external_call`). GCC sees which registers
same-file functions touch and may leave values in place across those calls. Pass arguments derived
from `opaque` to prevent the optimizer from specializing callees with constant inputs.

## Adding coverage

Add whatever exercises the new support to `variables.cpp`, rebuild, and refresh the snapshot. Since
addresses are absolute, the diff usually also shifts every function placed after the one you
touched; that churn is expected. What to review is that the variables you added show up the way
you expect.

The snapshot deliberately includes types symbolic cannot resolve yet, which show up as `Unknown`.
That is what makes it useful: adding support for a type turns into a visible snapshot diff instead
of requiring someone to remember to write a new test.

Inlined variables come from `inlined()`. It is always inlined, so its call in `inlining()` becomes a
`DW_TAG_inlined_subroutine` whose variable DIEs carry only a location plus a `DW_AT_abstract_origin`
reference. Its address is also taken, so GCC emits a standalone copy as well: a concrete out-of-line
`DW_TAG_subprogram` whose variables reference the same abstract instance. Symbolic follows the origin
to the abstract DIE that holds the name and type, so `param` and `doubled` show up by name under both
the inlined and the standalone `inlined` entries. At `-O2` the inlined copy only resolves `param`:
GCC describes `doubled` there as a computed expression, which symbolic does not evaluate yet.

`DW_AT_specification` on variables is handled by the same code path but is not in the fixture: in
C it never occurs on function-scoped variables, and in C++ it only appears on static data members and
namespace-scope definitions, which are not function-scoped.

Currently not covered, worth adding when the surrounding support lands:

- `PrimitiveTypeEncoding::Address` — no ordinary C type on this target maps to `DW_ATE_address`.
- Variables optimized down to a `DW_AT_const_value` instead of a location (`gone` in
  `optimized_out`) — symbolic drops these entirely today: present at `-O0`, absent at `-O2`.
- `DW_OP_entry_value` and `DW_OP_stack_value` location entries already occur in the fixture's
  DWARF (for example, the parameter tails in `float_registers`), but symbolic drops them today.
- Multi-operation memory locations such as the `DW_OP_fbreg, DW_OP_deref` that `arr` in `vla` gets
  at `-O0`. Only single-operation expressions are resolved, so `arr` has no location in the
  unoptimized snapshot and a `DW_OP_breg` one in the optimized snapshot.
- Non-DWARF formats. The same source should build to a PDB and a dSYM once those backends grow
  variable support.

## Lexical blocks

The separate `blocks` fixture tests mutually exclusive branch locals with
whole-block locations. To rebuild with Clang 20 and the Rust toolchain linker,
run the following in this directory.

```sh
clang -target x86_64-unknown-linux-gnu -O0 -gdwarf-4 -fdebug-compilation-dir=/fixture -c blocks.c -o /tmp/blocks.o
"$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/rust-lld" -flavor gnu -e test -o blocks /tmp/blocks.o
```
