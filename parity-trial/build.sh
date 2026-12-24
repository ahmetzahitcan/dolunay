#!/bin/bash
#
# Builds the model's side and the RTL's side in a new folder:
#
#   ./build.sh WORK [PATCH...]
#
# WORK must not exist yet, and should be outside the repository. Each PATCH is
# applied to the RTL, in order. Without any, the RTL is as committed.
set -euo pipefail

# The commits that the patches and the results in README.md are for.
rtl=9715032   # on ooo-lite
model=9f23016 # on golden

here=$(cd "$(dirname "$0")" && pwd)
repo=$(git -C "$here" rev-parse --show-toplevel)
mkdir "$1" && work=$(cd "$1" && pwd)
shift

git -C "$repo" archive "$rtl" src control_unit | tar -x -C "$work"
for patch in "$@"; do
    patch --binary -s -p1 -d "$work" < "$here/$patch"
done

git -C "$repo" archive "$model" golden/model | tar -x -C "$work"
cp -r "$repo/golden/model/berkeley-softfloat-3" "$work/golden/model/" # a submodule, so not in the archive
patch -s -p1 -d "$work" < "$here/model.patch"
mkdir "$work/golden/model/src/bin"
cp "$here/random_kernel.rs" "$work/golden/model/src/bin/"
(cd "$work/golden/model" && nice cargo build --quiet --offline --release --jobs 4 --bin random_kernel)

# The FPU's sources, where bender put them. Verilator finds a module by its
# file name; packages have to come first.
deps=$repo/.bender/git/checkouts
cells=$(echo "$deps"/common_cells-*/)
divider=$(echo "$deps"/fpu_div_sqrt_mvp-*/)
fpnew=$(echo "$deps"/fpnew-*/)
nice verilator --binary --timing --assert -Wno-fatal -Wno-lint -Wno-style \
    --top-module tb_trace --Mdir "$work/sim" -o sim --build-jobs 4 -CFLAGS -O1 \
    +define+TARGET_VERILATOR +incdir+"${cells}include" +libext+.sv+.v \
    "${cells}src/cf_math_pkg.sv" "${divider}hdl/defs_div_sqrt_mvp.sv" "${fpnew}src/fpnew_pkg.sv" \
    "$work"/src/{params,control_unit,core}_pkg.sv "$here/tb_trace.sv" \
    -y "$work/src" -y "${cells}src" -y "${divider}hdl" -y "${fpnew}src" \
    > "$work/verilator.log" 2>&1 || { grep "%Error" "$work/verilator.log"; exit 1; }
echo "built in $work"
