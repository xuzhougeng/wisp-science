# Prototype C — skill coverage (Q4)

Recipes: SYNTHETIC test corpus (seed 2, lineage view) plus 10 synthetic runs that call singlecell-qc's bundled scripts; only recipes with ≥ 4 distinct tokens (the ones that could trigger a suggestion) are checked. Skills: bundled `skills/`, `community-skills/examples/`, and 3 SYNTHETIC skills in `synthetic_skills/`.

## Skill fingerprints

| skill | source | code blocks/files tokenized | distinct tokens | covers (ground truth) |
|---|---|---|---|---|
| agent-infini | bundled | 5 | 2 | — |
| distill-concept-books | bundled | 22 | 195 | — |
| figure-composer | bundled | 1 | 17 | — |
| figure-style | bundled | 5 | 93 | — |
| literature-review | bundled | 1 | 25 | — |
| local-env-setup | bundled | 13 | 7 | — |
| paper-narrative | bundled | 1 | 2 | — |
| pdf-explore | bundled | 5 | 36 | — |
| pixi-environment-builder | bundled | 13 | 30 | — |
| public-data-access | bundled | 4 | 33 | — |
| remote-compute-ssh | bundled | 1 | 42 | — |
| research-integrity-audit | bundled | 2 | 121 | — |
| singlecell-qc | bundled | 30 | 80 | scrna_qc_py, scrna_qc_r, skillscript_qc |
| skill-creator | bundled | 2 | 19 | — |
| word-zotero-citations | bundled | 2 | 76 | — |
| bulk-rnaseq-deseq2 | synthetic | 5 | 17 | bulk_de_deseq2_r |
| chipseq-peaks | synthetic | 4 | 10 | chipseq_sh |
| germline-variant-calling | synthetic | 4 | 14 | variant_call_sh |

Skills with no fenced shell/Python/R code and no scripts (never match anything): analysis-workflow, audit-biomedical-paper-evidence, browser-use, compute-env-setup, computer-use, custom-theme, customize, indication-dossier, journal-club-ppt, probe-compute-environment, self-awareness, social-note, research-handoff

## Coverage threshold sweep (n=1, weighted directional containment of the recipe in the skill)

| θ_cov | covered runs missed (→ redundant suggestion) | of which caught by path rule | runs wrongly suppressed (no covering skill) | families wrongly suppressed | partial runs suppressed |
|---|---|---|---|---|---|
| 0.20 | 0/55 | 5 direct | 36/141 | atacseq_sh, bulk_de_pandas_py, plot_heatmap_py, plot_volcano_py | 16/30 |
| 0.25 | 0/55 | 5 direct | 27/141 | atacseq_sh, bulk_de_pandas_py, plot_heatmap_py, plot_volcano_py | 16/30 |
| 0.30 | 0/55 | 5 direct | 14/141 | atacseq_sh, bulk_de_pandas_py, plot_heatmap_py, plot_volcano_py | 14/30 |
| 0.35 | 1/55 | 5 direct | 9/141 | atacseq_sh, bulk_de_pandas_py | 7/30 |
| 0.40 | 3/55 | 5 direct | 7/141 | atacseq_sh, bulk_de_pandas_py | 4/30 |
| 0.45 | 4/55 | 5 direct | 4/141 | atacseq_sh, bulk_de_pandas_py | 3/30 |
| 0.50 | 7/55 | 5 direct | 3/141 | atacseq_sh, bulk_de_pandas_py | 2/30 |
| 0.55 | 13/55 | 5 direct | 3/141 | atacseq_sh, bulk_de_pandas_py | 1/30 |
| 0.60 | 13/55 | 5 direct | 2/141 | bulk_de_pandas_py | 0/30 |
| 0.65 | 18/55 | 5 direct | 1/141 | bulk_de_pandas_py | 0/30 |
| 0.70 | 23/55 | 5 direct | 1/141 | bulk_de_pandas_py | 0/30 |
| 0.75 | 25/55 | 5 direct | 1/141 | bulk_de_pandas_py | 0/30 |
| 0.80 | 29/55 | 5 direct | 1/141 | bulk_de_pandas_py | 0/30 |
| 0.85 | 39/55 | 5 direct | 0/141 | — | 0/30 |
| 0.90 | 41/55 | 5 direct | 0/141 | — | 0/30 |
| 0.95 | 44/55 | 5 direct | 0/141 | — | 0/30 |

Score distribution: cover: n=55, median 0.70, max 1.00; none: n=5991, median 0.00, max 0.83; partial: n=30, median 0.29, max 0.56

Highest scores among non-covering (run, skill) pairs: bulk_de_pandas_py vs research-integrity-audit: 0.83; atacseq_sh vs chipseq-peaks: 0.56; bulk_de_pandas_py vs singlecell-qc: 0.48; plot_heatmap_py vs singlecell-qc: 0.35; plot_volcano_py vs singlecell-qc: 0.32; scrna_qc_py vs research-integrity-audit: 0.26; atacseq_sh vs germline-variant-calling: 0.26; scrna_qc_py vs word-zotero-citations: 0.23; scrna_qc_py vs skill-creator: 0.23; scrna_qc_py vs public-data-access: 0.23

## Coverage threshold sweep (n=1+2, weighted directional containment of the recipe in the skill)

| θ_cov | covered runs missed (→ redundant suggestion) | of which caught by path rule | runs wrongly suppressed (no covering skill) | families wrongly suppressed | partial runs suppressed |
|---|---|---|---|---|---|
| 0.20 | 1/55 | 5 direct | 12/141 | atacseq_sh, bulk_de_pandas_py, plot_volcano_py | 5/30 |
| 0.25 | 2/55 | 5 direct | 10/141 | atacseq_sh, bulk_de_pandas_py | 2/30 |
| 0.30 | 3/55 | 5 direct | 8/141 | atacseq_sh, bulk_de_pandas_py | 1/30 |
| 0.35 | 4/55 | 5 direct | 3/141 | atacseq_sh, bulk_de_pandas_py | 0/30 |
| 0.40 | 12/55 | 5 direct | 2/141 | atacseq_sh, bulk_de_pandas_py | 0/30 |
| 0.45 | 17/55 | 5 direct | 0/141 | — | 0/30 |
| 0.50 | 23/55 | 5 direct | 0/141 | — | 0/30 |
| 0.55 | 30/55 | 5 direct | 0/141 | — | 0/30 |
| 0.60 | 39/55 | 5 direct | 0/141 | — | 0/30 |
| 0.65 | 40/55 | 5 direct | 0/141 | — | 0/30 |
| 0.70 | 45/55 | 5 direct | 0/141 | — | 0/30 |
| 0.75 | 48/55 | 5 direct | 0/141 | — | 0/30 |
| 0.80 | 50/55 | 5 direct | 0/141 | — | 0/30 |
| 0.85 | 50/55 | 5 direct | 0/141 | — | 0/30 |
| 0.90 | 50/55 | 5 direct | 0/141 | — | 0/30 |
| 0.95 | 50/55 | 5 direct | 0/141 | — | 0/30 |

Score distribution: cover: n=55, median 0.49, max 0.79; none: n=5991, median 0.00, max 0.44; partial: n=30, median 0.15, max 0.33

Highest scores among non-covering (run, skill) pairs: atacseq_sh vs chipseq-peaks: 0.44; bulk_de_pandas_py vs research-integrity-audit: 0.43; bulk_de_pandas_py vs singlecell-qc: 0.41; plot_volcano_py vs singlecell-qc: 0.22; atacseq_sh vs germline-variant-calling: 0.17; plot_heatmap_py vs singlecell-qc: 0.16; variant_call_sh vs chipseq-peaks: 0.15; chipseq_sh vs germline-variant-calling: 0.14; scrna_qc_py vs word-zotero-citations: 0.13; scrna_qc_py vs skill-creator: 0.13

