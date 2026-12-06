#!/bin/sh
# Prototype D remote kit (NOT run yet). Read-only on the remote host except one
# mktemp directory that is removed at the end. Run from the client as:
#   ssh <host> sh -s < remote_bench.sh > remote_result.txt
# It executes only well-known tools with their rule-table version argument,
# with stdin closed and a 5 s kill timeout.
set -u
TOOLS="bwa samtools bcftools bedtools STAR minimap2 fastqc gatk picard snakemake nextflow Rscript python3 java conda mamba micromamba pixi module singularity apptainer sha256sum"
now() { date +%s.%N 2>/dev/null; }
echo "== node"; uname -srm; cat /etc/os-release 2>/dev/null | grep -E '^(ID|VERSION_ID)='
echo "== fork cost: 200 x /bin/true"
t0=$(now); i=0; while [ $i -lt 200 ]; do /bin/true; i=$((i+1)); done; t1=$(now)
echo "fork200 $t0 $t1"
echo "== resolve"
for n in $TOOLS; do
  p=$(command -v -- "$n" 2>/dev/null) || { echo "R|$n|missing"; continue; }
  case $p in /*) ;; *) echo "R|$n|nonfile|$p"; continue;; esac
  r=$(readlink -f -- "$p")
  fs=$(stat -f -c %T -- "$r" 2>/dev/null)
  echo "R|$n|$p|$r|$(stat -L -c '%i %s %.9Y %.9Z %h' -- "$r")|$fs|$(head -c 2 -- "$r" | od -An -tx1 | tr -d ' ')"
  pre=${r%/bin/*}; [ -d "$pre/conda-meta" ] && echo "C|$n|$(ls "$pre/conda-meta" | wc -l)|$(grep -l "\"bin/${p##*/}\"" "$pre"/conda-meta/*.json 2>/dev/null | head -n 1 | sed 's#.*/##')"
done
echo "== mounts of resolved paths (nfs/lustre/gpfs options)"
grep -E ' (nfs4?|lustre|gpfs|cvmfs|fuse\.[a-z]+|beegfs) ' /proc/mounts 2>/dev/null | awk '{print $2, $3, $4}' | head -20
echo "== modules"; echo "LOADEDMODULES=${LOADEDMODULES:-}"; echo "MODULEPATH set: ${MODULEPATH:+yes}"
echo "== probes (rule-table args, stdin closed, 5 s timeout, scratch cwd)"
d=$(mktemp -d); cd "$d" || exit 1
pr() { n=$1; shift; p=$(command -v -- "$n" 2>/dev/null) || return
  t0=$(now); out=$(HOME="$d" timeout -s KILL 5 "$p" "$@" </dev/null 2>&1 | head -c 300 | tr '\n' ' '); rc=$?; t1=$(now)
  echo "P|$n|$t0|$t1|$out"; }
for k in 1 2; do
  pr samtools --version; pr bcftools --version; pr bwa; pr bedtools --version; pr STAR --version
  pr minimap2 --version; pr python3 --version; pr Rscript --version; pr java -version
  pr snakemake --version; pr conda --version; pr fastqc --version; pr nextflow -v; pr gatk --version
done
echo "== hash cost of the largest resolved binary"
big=$(for n in $TOOLS; do p=$(command -v -- "$n" 2>/dev/null) && readlink -f -- "$p"; done | xargs ls -S 2>/dev/null | head -n 1)
[ -n "$big" ] && { t0=$(now); sha256sum "$big" >/dev/null; t1=$(now); echo "H|$(stat -c %s "$big")|$t0|$t1"; }
cd /; rm -rf "$d"
