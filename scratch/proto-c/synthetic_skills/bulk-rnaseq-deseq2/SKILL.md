---
name: bulk-rnaseq-deseq2
description: SYNTHETIC test skill. Differential expression from a gene count matrix with DESeq2.
---

# Bulk RNA-seq differential expression (DESeq2)

## Load counts and sample sheet

```r
library(DESeq2)
counts <- as.matrix(read.delim("counts/gene_counts.tsv", row.names = 1, check.names = FALSE))
samples <- read.csv("metadata/samples.csv", row.names = 1)
stopifnot(all(colnames(counts) == rownames(samples)))
samples$condition <- relevel(factor(samples$condition), ref = "control")
```

## Fit

```r
dds <- DESeqDataSetFromMatrix(countData = counts, colData = samples, design = ~ batch + condition)
dds <- dds[rowSums(counts(dds) >= 10) >= 3, ]
dds <- DESeq(dds)
resultsNames(dds)
```

## Results and shrinkage

```r
res <- results(dds, name = "condition_treated_vs_control", alpha = 0.05)
res_shr <- lfcShrink(dds, coef = "condition_treated_vs_control", type = "apeglm")
summary(res_shr)
write.csv(as.data.frame(res_shr[order(res_shr$padj), ]), "results/deseq2_treated_vs_control.csv")
```

## QC plots

```r
vsd <- vst(dds, blind = FALSE)
plotPCA(vsd, intgroup = c("condition", "batch"))
plotMA(res_shr, ylim = c(-3, 3))
pheatmap::pheatmap(assay(vsd)[head(order(res_shr$padj), 50), ], scale = "row")
```

## Volcano

```r
EnhancedVolcano::EnhancedVolcano(res_shr, lab = rownames(res_shr), x = "log2FoldChange", y = "padj")
ggplot2::ggsave("figures/volcano.pdf", width = 5, height = 5)
```
