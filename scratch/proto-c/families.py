"""SYNTHETIC workflow families for prototype C.

Each family is a canonical workflow written from public practice (the scanpy /
Seurat QC code follows the bundled `skills/singlecell-qc` references; the
pandas bulk-DE family follows prototype A's 52-cell session; the rest follow
the standard tool documentation). The generator in corpus.py renders several
"runs" per family with different samples/parameters and perturbations.

Placeholders: @s@ sample, @s2@ second sample, @S@ SRA accession, @d@ data dir,
@g@ reference dir, @n@ integer, @f@ float. Python templates use canonical
aliases (sc, pd, np, plt, sns); R templates write `pkg::fn` for every
non-base package (corpus.py strips the prefix and adds library() in the
"library" style).

Step fields: k kind (py|r|shell), t template, alt equivalent alternatives,
opt may be omitted, grp steps with the same grp id are independent and may be
reordered.
"""


def S(k, t, alt=None, opt=False, grp=None):
    return {"k": k, "t": t, "alt": alt or [], "opt": opt, "grp": grp}


def P(t, **kw):
    return S("py", t, **kw)


def R(t, **kw):
    return S("r", t, **kw)


def SH(t, **kw):
    return S("shell", t, **kw)


FASTP = SH("fastp -i @d@/@s@_R1.fastq.gz -I @d@/@s@_R2.fastq.gz -o trim/@s@_R1.fq.gz -O trim/@s@_R2.fq.gz -w @n@ -j qc/@s@.fastp.json",
           alt=["trim_galore --paired -j @n@ -o trim/ @d@/@s@_R1.fastq.gz @d@/@s@_R2.fastq.gz",
                "cutadapt -a AGATCGGAAGAGC -A AGATCGGAAGAGC -j @n@ -o trim/@s@_R1.fq.gz -p trim/@s@_R2.fq.gz @d@/@s@_R1.fastq.gz @d@/@s@_R2.fastq.gz"])
FASTQC = SH("fastqc -t @n@ -o qc/ @d@/@s@_R1.fastq.gz @d@/@s@_R2.fastq.gz", opt=True, grp=1)
MULTIQC = SH("multiqc . -o qc/multiqc -f", opt=True)

SC_READ = P('adata = sc.read_10x_mtx("@d@/@s@/outs/raw_feature_bc_matrix", var_names="gene_symbols", make_unique=True)',
            alt=['adata = sc.read_10x_h5("@d@/@s@/outs/raw_feature_bc_matrix.h5")'])
SC_FLAGS = P('adata.var["mt"] = adata.var_names.str.startswith("MT-")\nadata.var["rb"] = adata.var_names.str.startswith(("RPS", "RPL"))')
SC_QCM = P('sc.pp.calculate_qc_metrics(adata, qc_vars=["mt", "rb"], percent_top=None, log1p=False, inplace=True)')

DE_READ_R = [
    R('cts <- as.matrix(utils::read.csv("@d@/counts.csv", row.names = 1))'),
    R('coldata <- utils::read.csv("@d@/samples.csv", row.names = 1)\ncoldata$condition <- factor(coldata$condition)'),
]
GG_VOLCANO = R('p <- ggplot2::ggplot(as.data.frame(res), ggplot2::aes(x = log2FoldChange, y = -log10(padj))) + ggplot2::geom_point(size = 0.5)\nggplot2::ggsave("figure/volcano_@s@.pdf", p, width = 4, height = 4)')

PLOT_LOAD_PY = [
    P('res = pd.read_csv("result/de_@s@.csv", index_col=0)'),
    P('res = res.dropna(subset=["padj"])\nres = res[res["baseMean"] > @n@]'),
]
PLOT_LOAD_R = [
    R('df <- readr::read_csv("@d@/measurements_@s@.csv")'),
    R('df <- dplyr::filter(df, !is.na(value))', alt=['df <- df |> dplyr::filter(!is.na(value), value > 0)']),
    R('df <- dplyr::mutate(df, group = factor(group, levels = c("ctrl", "trt")))'),
]
BOWTIE_IDX = SH("bowtie2-build --threads @n@ @g@/genome.fa @g@/bt2", opt=True)
PICARD_MD = SH("picard MarkDuplicates I=aln/@s@.bam O=aln/@s@.dedup.bam M=qc/@s@.dup_metrics.txt REMOVE_DUPLICATES=true",
               alt=["java -Xmx@n@g -jar /opt/picard.jar MarkDuplicates I=aln/@s@.bam O=aln/@s@.dedup.bam M=qc/@s@.dup.txt REMOVE_DUPLICATES=true",
                    "samtools markdup -r -@ @n@ aln/@s@.bam aln/@s@.dedup.bam"])

FAMILIES = {
    # ------------------------------------------------------------- python --
    "scrna_qc_py": dict(
        imports=[("scanpy", "sc"), ("numpy", "np"), ("matplotlib.pyplot", "plt")], var="adata",
        steps=[
            SC_READ, SC_FLAGS, SC_QCM,
            P('adata.obs["n_genes"] = adata.obs["n_genes_by_counts"]\nadata.obs["n_UMIs"] = adata.obs["total_counts"]\nadata.obs["mito_frac"] = adata.obs["pct_counts_mt"] / 100.0'),
            P('sc.pl.violin(adata, ["n_genes", "n_UMIs", "mito_frac"], jitter=0.4, multi_panel=True, save="_@s@_qc.pdf")', opt=True, grp=1),
            P('fig, ax = plt.subplots(figsize=(4, 4))\nax.scatter(adata.obs["mito_frac"], adata.obs["n_genes"], s=1, alpha=0.3, rasterized=True)\nax.set_yscale("log")\nfig.savefig("figure/qc/@s@_scatter.pdf", dpi=300)', opt=True, grp=1),
            P('import scrublet as scr\nhq = adata.obs["n_genes"] >= @n@\nscrub = scr.Scrublet(adata[hq].X, expected_doublet_rate=0.06)\nscores, preds = scrub.scrub_doublets(min_counts=2, min_cells=3, n_prin_comps=30)\nadata.obs["doublet_score"] = float("nan")\nadata.obs.loc[hq, "doublet_score"] = scores',
              alt=['sc.pp.scrublet(adata, expected_doublet_rate=0.06)\nadata.obs["doublet_score"] = adata.obs["doublet_score"].astype(float)'], opt=True),
            P('keep = (adata.obs["n_genes"] >= @n@) & (adata.obs["n_UMIs"] >= @n@) & (adata.obs["mito_frac"] < @f@)\nadata = adata[keep].copy()\nsc.pp.filter_genes(adata, min_cells=@n@)'),
            P('adata.write_h5ad("result/qc/@s@/filtered.h5ad", compression="gzip")\nadata.obs.to_csv("result/qc/@s@/metadata.tsv", sep="\\t")'),
        ],
        explore=[
            P("sc.pl.highest_expr_genes(adata, n_top=20)"),
            P('sc.pl.scatter(adata, x="total_counts", y="pct_counts_mt")'),
            P('import seaborn as sns\nsns.histplot(adata.obs["n_genes"], bins=100)'),
            P('lu = np.log10(adata.obs["n_UMIs"])\nmad = np.median(np.abs(lu - np.median(lu)))\nprint(np.median(lu) - 3 * mad)'),
        ]),
    "scrna_cluster_py": dict(
        imports=[("scanpy", "sc"), ("numpy", "np")], var="adata",
        steps=[
            SC_READ, SC_FLAGS, SC_QCM,
            P("sc.pp.filter_cells(adata, min_genes=@n@)\nsc.pp.filter_genes(adata, min_cells=@n@)\nadata = adata[adata.obs.pct_counts_mt < @n@].copy()"),
            P('adata.layers["counts"] = adata.X.copy()\nsc.pp.normalize_total(adata, target_sum=1e4)\nsc.pp.log1p(adata)'),
            P('sc.pp.highly_variable_genes(adata, n_top_genes=@n@, flavor="seurat_v3", layer="counts")'),
            P("sc.pp.scale(adata, max_value=10)", opt=True),
            P("sc.tl.pca(adata, n_comps=@n@)"),
            P("sc.pl.pca_variance_ratio(adata, log=True)", opt=True),
            P("sc.pp.neighbors(adata, n_neighbors=@n@, n_pcs=@n@)"),
            P("sc.tl.umap(adata)", grp=2),
            P("sc.tl.leiden(adata, resolution=@f@)", alt=["sc.tl.louvain(adata, resolution=@f@)"], grp=2),
            P('sc.pl.umap(adata, color=["leiden"], save="_@s@.pdf")'),
            P('sc.tl.rank_genes_groups(adata, "leiden", method="wilcoxon")'),
            P("sc.pl.rank_genes_groups_dotplot(adata, n_genes=5)", opt=True),
            P('adata.write_h5ad("result/@s@_clustered.h5ad")'),
        ],
        explore=[
            P('sc.tl.tsne(adata)\nsc.pl.tsne(adata, color="leiden")'),
            P('sc.tl.leiden(adata, resolution=2.0, key_added="leiden_hi")\nsc.pl.umap(adata, color="leiden_hi")'),
            P('sc.external.pp.harmony_integrate(adata, "batch")'),
            P('sc.pl.umap(adata, color=["CD3E", "MS4A1", "LYZ"])'),
        ]),
    "bulk_de_pandas_py": dict(
        imports=[("pandas", "pd"), ("numpy", "np"), ("matplotlib.pyplot", "plt"), "from scipy import stats",
                 "from statsmodels.stats.multitest import multipletests"], var="counts",
        steps=[
            P('counts = pd.read_csv("@d@/counts.csv", index_col=0)'),
            P('meta = pd.read_csv("@d@/samples.csv")'),
            P("counts = counts[counts.sum(axis=1) > @n@]"),
            P("cpm = counts / counts.sum(axis=0) * 1e6\nlogcpm = np.log2(cpm + 1)"),
            P('ctrl = meta.loc[meta.group == "ctrl", "sample"]\ntrt = meta.loc[meta.group == "trt", "sample"]'),
            P("lfc = logcpm[trt].mean(axis=1) - logcpm[ctrl].mean(axis=1)"),
            P("t, p = stats.ttest_ind(logcpm[trt], logcpm[ctrl], axis=1)",
              alt=["p = stats.mannwhitneyu(logcpm[trt], logcpm[ctrl], axis=1).pvalue"]),
            P('padj = multipletests(p, method="fdr_bh")[1]'),
            P('res = pd.DataFrame({"lfc": lfc, "p": p, "padj": padj})\nres.to_csv("result/de_@s@.csv")'),
            P('plt.figure()\nplt.scatter(res.lfc, -np.log10(res.p), s=2)\nplt.axhline(-np.log10(0.05))\nplt.savefig("figure/volcano_@s@.svg")'),
        ],
        explore=[
            P("X = logcpm.values - logcpm.values.mean(axis=0)\nU, S_, Vt = np.linalg.svd(X, full_matrices=False)\nplt.scatter(Vt[0], Vt[1])"),
            P("logcpm.corr()"),
            P("np.random.seed(0)\nnull = np.array([np.random.permutation(lfc.values) for _ in range(100)])"),
        ]),
    "plot_volcano_py": dict(
        imports=[("pandas", "pd"), ("numpy", "np"), ("matplotlib.pyplot", "plt")], var="res",
        steps=PLOT_LOAD_PY + [
            P('res["nlp"] = -np.log10(res["padj"])\nres["sig"] = (res["padj"] < @f@) & (res["log2FoldChange"].abs() > 1)'),
            P("fig, ax = plt.subplots(figsize=(5, 4))"),
            P('ax.scatter(res.loc[~res.sig, "log2FoldChange"], res.loc[~res.sig, "nlp"], s=2, c="grey")\nax.scatter(res.loc[res.sig, "log2FoldChange"], res.loc[res.sig, "nlp"], s=2, c="red")'),
            P('ax.axhline(-np.log10(@f@), ls="--")\nax.axvline(-1, ls="--")\nax.axvline(1, ls="--")', grp=3),
            P('for g, r in res[res.sig].nsmallest(10, "padj").iterrows():\n    ax.annotate(g, (r.log2FoldChange, r.nlp), fontsize=6)', opt=True, grp=3),
            P('ax.set_xlabel("log2 fold change")\nax.set_ylabel("-log10 padj")', grp=3),
            P('fig.savefig("figure/volcano_@s@.pdf", dpi=300)'),
        ],
        explore=[P("res.describe()"), P("plt.hist(res.pvalue, bins=50)\nplt.show()"),
                 P('res.sort_values("padj").head(20)')]),
    "plot_heatmap_py": dict(
        imports=[("pandas", "pd"), ("numpy", "np"), ("matplotlib.pyplot", "plt"), ("seaborn", "sns")], var="res",
        steps=PLOT_LOAD_PY + [
            P('top = res[res.padj < @f@].nsmallest(@n@, "padj").index'),
            P('expr = pd.read_csv("@d@/logcpm.csv", index_col=0).loc[top]'),
            P("z = expr.sub(expr.mean(axis=1), axis=0).div(expr.std(axis=1), axis=0)",
              alt=["from scipy import stats\nz = pd.DataFrame(stats.zscore(expr, axis=1), index=expr.index, columns=expr.columns)"]),
            P('g = sns.clustermap(z, cmap="RdBu_r", center=0, figsize=(6, 8))\ng.savefig("figure/heatmap_@s@.pdf")',
              alt=['fig, ax = plt.subplots(figsize=(6, 8))\nsns.heatmap(z, cmap="RdBu_r", center=0, ax=ax)\nfig.savefig("figure/heatmap_@s@.pdf")']),
        ],
        explore=[P("res.describe()"), P("sns.clustermap(z.T)"), P("expr.corr()")]),
    # ------------------------------------------------------------------ R --
    "scrna_qc_r": dict(
        var="metadata",
        steps=[
            R('read_10x_counts <- function(matrix_dir) {\n  counts <- Matrix::readMM(file.path(matrix_dir, "matrix.mtx.gz"))\n  counts <- as(counts, "CsparseMatrix")\n  features <- utils::read.table(file.path(matrix_dir, "features.tsv.gz"), header = FALSE)\n  barcodes <- utils::read.table(file.path(matrix_dir, "barcodes.tsv.gz"), header = FALSE)\n  rownames(counts) <- make.unique(features$V2)\n  colnames(counts) <- barcodes$V1\n  counts\n}\ncounts <- read_10x_counts("@d@/@s@/outs/raw_feature_bc_matrix")',
              alt=['counts <- Seurat::Read10X("@d@/@s@/outs/raw_feature_bc_matrix")']),
            R('metadata <- data.frame(row.names = colnames(counts), n_genes = Matrix::colSums(counts > 0), n_UMIs = Matrix::colSums(counts))'),
            R('mito_genes <- grep("^MT-", rownames(counts), value = TRUE)\nmetadata$mito_frac <- Matrix::colSums(counts[mito_genes, , drop = FALSE]) / metadata$n_UMIs'),
            R('rb_genes <- grep("^(RPS|RPL)", rownames(counts), value = TRUE)\nmetadata$pct_counts_rb <- 100 * Matrix::colSums(counts[rb_genes, , drop = FALSE]) / metadata$n_UMIs', opt=True),
            R("metadata$is_HQ <- metadata$n_genes >= @n@"),
            R('sce <- SingleCellExperiment::SingleCellExperiment(assays = list(counts = counts[, metadata$is_HQ]))\nsce <- celda::decontX(sce)\nmetadata$ambient_frac <- NA_real_\nmetadata[colnames(sce), "ambient_frac"] <- SummarizedExperiment::colData(sce)$decontX_contamination', opt=True),
            R('seu <- Seurat::CreateSeuratObject(counts = counts[, metadata$is_HQ])\nseu <- Seurat::NormalizeData(seu)\nseu <- Seurat::CellCycleScoring(seu, s.features = Seurat::cc.genes.updated.2019$s.genes, g2m.features = Seurat::cc.genes.updated.2019$g2m.genes)', opt=True),
            R("keep <- with(metadata, n_genes >= @n@ & n_genes <= @n@ & n_UMIs >= @n@ & mito_frac < @f@)\ncounts_filt <- counts[, keep]"),
            R('out_dir <- "result/01-qc/@s@"\ndir.create(out_dir, recursive = TRUE, showWarnings = FALSE)\nutils::write.table(metadata, file.path(out_dir, "metadata.tsv"), sep = "\\t", quote = FALSE)'),
            R('p <- ggplot2::ggplot(metadata, ggplot2::aes(x = mito_frac, y = n_genes)) + ggplot2::geom_point(size = 0.1, alpha = 0.2) + ggplot2::scale_y_log10()\nggplot2::ggsave("figure/01-qc/@s@_qc_scatter.pdf", p, width = 4, height = 4)', opt=True),
        ],
        explore=[R("hist(log10(metadata$n_UMIs), breaks = 100)"), R("quantile(metadata$mito_frac, c(0.5, 0.9, 0.99))"),
                 R("boxplot(metadata$n_genes ~ metadata$is_HQ)")]),
    "scrna_cluster_r": dict(
        var="seu",
        steps=[
            R('seu <- Seurat::CreateSeuratObject(counts = Seurat::Read10X("@d@/@s@/outs/filtered_feature_bc_matrix"), min.cells = @n@, min.features = @n@)'),
            R('seu[["percent.mt"]] <- Seurat::PercentageFeatureSet(seu, pattern = "^MT-")'),
            R('Seurat::VlnPlot(seu, features = c("nFeature_RNA", "nCount_RNA", "percent.mt"), ncol = 3)', opt=True),
            R("seu <- subset(seu, subset = nFeature_RNA > @n@ & percent.mt < @n@)"),
            R("seu <- Seurat::NormalizeData(seu)"),
            R('seu <- Seurat::FindVariableFeatures(seu, selection.method = "vst", nfeatures = @n@)'),
            R("seu <- Seurat::ScaleData(seu)"),
            R("seu <- Seurat::RunPCA(seu, npcs = @n@)"),
            R("Seurat::ElbowPlot(seu)", opt=True),
            R("seu <- Seurat::FindNeighbors(seu, dims = 1:@n@)"),
            R("seu <- Seurat::FindClusters(seu, resolution = @f@)"),
            R("seu <- Seurat::RunUMAP(seu, dims = 1:@n@)"),
            R('Seurat::DimPlot(seu, reduction = "umap", label = TRUE)\nggplot2::ggsave("figure/@s@_umap.pdf")'),
            R('markers <- Seurat::FindAllMarkers(seu, only.pos = TRUE, min.pct = 0.25)\nutils::write.csv(markers, "result/@s@_markers.csv")'),
            R('saveRDS(seu, "result/@s@.rds")', opt=True),
        ],
        explore=[R('Seurat::FeaturePlot(seu, features = c("CD3E", "MS4A1"))'), R("seu <- Seurat::RunTSNE(seu)"),
                 R("clustree::clustree(seu)"), R("table(seu$seurat_clusters)")]),
    "bulk_de_deseq2_r": dict(
        var="res",
        steps=DE_READ_R + [
            R("dds <- DESeq2::DESeqDataSetFromMatrix(countData = cts, colData = coldata, design = ~ condition)"),
            R("keep <- rowSums(DESeq2::counts(dds) >= @n@) >= @n@\ndds <- dds[keep, ]", opt=True),
            R("dds <- DESeq2::DESeq(dds)"),
            R('res <- DESeq2::results(dds, contrast = c("condition", "trt", "ctrl"), alpha = @f@)'),
            R('res <- DESeq2::lfcShrink(dds, coef = 2, type = "apeglm")', opt=True),
            R('vsd <- DESeq2::vst(dds, blind = FALSE)\nDESeq2::plotPCA(vsd, intgroup = "condition")', opt=True, grp=4),
            R('utils::write.csv(as.data.frame(res[order(res$padj), ]), "result/deseq2_@s@.csv")', grp=4),
            R('EnhancedVolcano::EnhancedVolcano(res, lab = rownames(res), x = "log2FoldChange", y = "padj")',
              alt=[GG_VOLCANO["t"]], grp=4),
        ],
        explore=[R("DESeq2::plotMA(res, ylim = c(-2, 2))"), R("DESeq2::plotDispEsts(dds)"),
                 R("pheatmap::pheatmap(SummarizedExperiment::assay(vsd)[head(order(res$padj), 30), ])"), R("summary(res)")]),
    "bulk_de_edger_r": dict(
        var="y",
        steps=DE_READ_R + [
            R("y <- edgeR::DGEList(counts = cts, group = coldata$condition)"),
            R("keep <- edgeR::filterByExpr(y)\ny <- y[keep, , keep.lib.sizes = FALSE]"),
            R("y <- edgeR::calcNormFactors(y)", alt=["y <- edgeR::normLibSizes(y)"]),
            R("design <- stats::model.matrix(~ condition, data = coldata)"),
            R("y <- edgeR::estimateDisp(y, design)"),
            R("fit <- edgeR::glmQLFit(y, design)"),
            R("qlf <- edgeR::glmQLFTest(fit, coef = 2)"),
            R("res <- edgeR::topTags(qlf, n = Inf)$table\nutils::write.csv(res, \"result/edger_@s@.csv\")"),
            R('p <- ggplot2::ggplot(res, ggplot2::aes(x = logFC, y = -log10(FDR))) + ggplot2::geom_point(size = 0.5)\nggplot2::ggsave("figure/volcano_@s@.pdf", p, width = 4, height = 4)', opt=True),
        ],
        explore=[R("edgeR::plotMDS(y)"), R("edgeR::plotBCV(y)"), R("limma::plotMD(qlf)"), R("summary(limma::decideTests(qlf))")]),
    "plot_box_r": dict(
        var="df",
        steps=PLOT_LOAD_R + [
            R("p <- ggplot2::ggplot(df, ggplot2::aes(group, value, fill = group)) + ggplot2::geom_boxplot(outlier.shape = NA) + ggplot2::geom_jitter(width = 0.2, size = 1)"),
            R('p <- p + ggpubr::stat_compare_means(method = "wilcox.test")', opt=True),
            R("p <- p + ggplot2::theme_classic() + ggplot2::labs(x = NULL, y = \"value\")"),
            R('ggplot2::ggsave("figure/box_@s@.pdf", p, width = 4, height = 4)'),
        ],
        explore=[R("summary(df)"), R("table(df$group)"), R("hist(df$value)")]),
    "plot_scatter_r": dict(
        var="df",
        steps=PLOT_LOAD_R + [
            R('p <- ggplot2::ggplot(df, ggplot2::aes(x = dose, y = value, colour = group)) + ggplot2::geom_point(size = 1.5) + ggplot2::geom_smooth(method = "lm", se = TRUE)'),
            R("fit <- stats::lm(value ~ dose * group, data = df)\nsummary(fit)", opt=True),
            R("p <- p + ggplot2::scale_x_log10()", opt=True),
            R("p <- p + ggplot2::theme_classic() + ggplot2::labs(x = \"dose\", y = \"value\")"),
            R('ggplot2::ggsave("figure/scatter_@s@.pdf", p, width = 4, height = 4)'),
        ],
        explore=[R("summary(df)"), R("cor(df$dose, df$value)"), R("plot(df$dose, df$value)")]),
    # -------------------------------------------------------------- shell --
    "rnaseq_align_sh": dict(
        var=None,
        steps=[
            SH("STAR --runMode genomeGenerate --genomeDir @g@/star_idx --genomeFastaFiles @g@/genome.fa --sjdbGTFfile @g@/genes.gtf --runThreadN @n@", opt=True),
            FASTQC, FASTP,
            SH("STAR --runThreadN @n@ --genomeDir @g@/star_idx --readFilesIn trim/@s@_R1.fq.gz trim/@s@_R2.fq.gz --readFilesCommand zcat --outSAMtype BAM SortedByCoordinate --outFileNamePrefix aln/@s@_",
               alt=["hisat2 -p @n@ -x @g@/hisat_idx -1 trim/@s@_R1.fq.gz -2 trim/@s@_R2.fq.gz | samtools sort -@ @n@ -o aln/@s@_Aligned.sortedByCoord.out.bam -"]),
            SH("samtools index aln/@s@_Aligned.sortedByCoord.out.bam"),
            SH("samtools flagstat aln/@s@_Aligned.sortedByCoord.out.bam > qc/@s@.flagstat", opt=True),
            SH("featureCounts -T @n@ -p -a @g@/genes.gtf -o counts/featurecounts.txt aln/*.bam",
               alt=["htseq-count -f bam -r pos -s no aln/@s@_Aligned.sortedByCoord.out.bam @g@/genes.gtf > counts/@s@.txt"]),
            MULTIQC,
        ],
        explore=[SH("samtools view -c aln/@s@_Aligned.sortedByCoord.out.bam"),
                 SH("qualimap rnaseq -bam aln/@s@_Aligned.sortedByCoord.out.bam -gtf @g@/genes.gtf -outdir qc/qualimap"),
                 SH("seqkit stats trim/*.fq.gz"), SH("infer_experiment.py -r @g@/genes.bed -i aln/@s@_Aligned.sortedByCoord.out.bam")]),
    "rnaseq_salmon_mixed": dict(
        var="txi",
        steps=[
            SH("salmon index -t @g@/transcripts.fa -i @g@/salmon_idx -k 31 -p @n@", opt=True),
            FASTP,
            SH("salmon quant -i @g@/salmon_idx -l A -1 trim/@s@_R1.fq.gz -2 trim/@s@_R2.fq.gz -p @n@ --validateMappings -o quant/@s@",
               alt=["kallisto quant -i @g@/kallisto.idx -o quant/@s@ -b 100 -t @n@ trim/@s@_R1.fq.gz trim/@s@_R2.fq.gz"]),
            MULTIQC,
            R('samples <- utils::read.csv("@d@/samples.csv")\nfiles <- file.path("quant", samples$sample, "quant.sf")\nnames(files) <- samples$sample'),
            R('tx2gene <- utils::read.csv("@g@/tx2gene.csv")\ntxi <- tximport::tximport(files, type = "salmon", tx2gene = tx2gene)'),
            R("dds <- DESeq2::DESeqDataSetFromTximport(txi, colData = samples, design = ~ condition)"),
            R("dds <- DESeq2::DESeq(dds)"),
            R('res <- DESeq2::results(dds)\nutils::write.csv(as.data.frame(res), "result/salmon_deseq2_@s@.csv")'),
        ],
        explore=[SH("grep -i 'mapping rate' quant/@s@/logs/salmon_quant.log"), R("head(txi$counts)"),
                 R("DESeq2::plotMA(res)")]),
    "variant_call_sh": dict(
        var=None,
        steps=[
            SH("bwa index @g@/ref.fa", opt=True, grp=5), SH("samtools faidx @g@/ref.fa", opt=True, grp=5),
            SH("gatk CreateSequenceDictionary -R @g@/ref.fa", opt=True, grp=5),
            SH("fastp -i @d@/@s@_R1.fastq.gz -I @d@/@s@_R2.fastq.gz -o trim/@s@_R1.fq.gz -O trim/@s@_R2.fq.gz -w @n@", opt=True),
            SH("bwa mem -t @n@ -R '@RG\\tID:@s@\\tSM:@s@' @g@/ref.fa trim/@s@_R1.fq.gz trim/@s@_R2.fq.gz | samtools sort -@ @n@ -o aln/@s@.sorted.bam -",
               alt=["bwa-mem2 mem -t @n@ @g@/ref.fa trim/@s@_R1.fq.gz trim/@s@_R2.fq.gz | samtools sort -@ @n@ -o aln/@s@.sorted.bam -",
                    "bwa mem -t @n@ @g@/ref.fa trim/@s@_R1.fq.gz trim/@s@_R2.fq.gz > aln/@s@.sam\nsamtools sort -@ @n@ -o aln/@s@.sorted.bam aln/@s@.sam"]),
            SH("samtools index aln/@s@.sorted.bam"),
            SH("gatk MarkDuplicates -I aln/@s@.sorted.bam -O aln/@s@.dedup.bam -M qc/@s@.dup.txt",
               alt=["picard MarkDuplicates I=aln/@s@.sorted.bam O=aln/@s@.dedup.bam M=qc/@s@.dup.txt"]),
            SH("gatk BaseRecalibrator -I aln/@s@.dedup.bam -R @g@/ref.fa --known-sites @g@/dbsnp.vcf.gz -O qc/@s@.recal.table\ngatk ApplyBQSR -I aln/@s@.dedup.bam -R @g@/ref.fa --bqsr-recal-file qc/@s@.recal.table -O aln/@s@.bqsr.bam", opt=True),
            SH("gatk --java-options '-Xmx@n@g' HaplotypeCaller -R @g@/ref.fa -I aln/@s@.dedup.bam -O vcf/@s@.vcf.gz",
               alt=["bcftools mpileup -f @g@/ref.fa aln/@s@.dedup.bam | bcftools call -mv -Oz -o vcf/@s@.vcf.gz"]),
            SH("bcftools view -i 'QUAL>@n@ && DP>@n@' vcf/@s@.vcf.gz -Oz -o vcf/@s@.filt.vcf.gz",
               alt=["gatk VariantFiltration -V vcf/@s@.vcf.gz --filter-expression 'QD < 2.0' --filter-name LowQD -O vcf/@s@.filt.vcf.gz"]),
            SH("bcftools stats vcf/@s@.filt.vcf.gz > qc/@s@.vcfstats.txt", opt=True),
        ],
        explore=[SH("samtools depth -a aln/@s@.sorted.bam | awk '{sum+=$3} END {print sum/NR}'"),
                 SH("bcftools query -f '%CHROM\\t%POS\\n' vcf/@s@.vcf.gz | head"), SH("mosdepth -n qc/@s@ aln/@s@.dedup.bam")]),
    "chipseq_sh": dict(
        var=None,
        steps=[
            BOWTIE_IDX, FASTQC,
            SH("trim_galore -o trim/ @d@/@s@.fastq.gz", alt=["fastp -i @d@/@s@.fastq.gz -o trim/@s@_trimmed.fq.gz -w @n@"]),
            SH("bowtie2 -p @n@ -x @g@/bt2 -U trim/@s@_trimmed.fq.gz | samtools view -b -q @n@ - | samtools sort -o aln/@s@.bam -"),
            SH("samtools index aln/@s@.bam"),
            PICARD_MD,
            SH("macs2 callpeak -t aln/@s@.dedup.bam -c aln/@s2@.dedup.bam -f BAM -g hs -n @s@ --outdir peaks/ -q @f@",
               alt=["macs3 callpeak -t aln/@s@.dedup.bam -c aln/@s2@.dedup.bam -f BAM -g hs -n @s@ --outdir peaks/ -q @f@"]),
            SH("bamCoverage -b aln/@s@.dedup.bam -o bw/@s@.bw --normalizeUsing RPKM -p @n@"),
            SH("computeMatrix reference-point -S bw/@s@.bw -R @g@/genes.bed -a 3000 -b 3000 -o mat/@s@.gz", opt=True, grp=6),
            SH("plotHeatmap -m mat/@s@.gz -out figure/@s@_heatmap.pdf", opt=True, grp=6),
            SH("findMotifsGenome.pl peaks/@s@_summits.bed hg38 motifs/@s@ -size 200", opt=True),
        ],
        explore=[SH("bedtools intersect -a peaks/@s@_peaks.narrowPeak -b @g@/blacklist.bed -v > peaks/@s@.clean.bed"),
                 SH("plotFingerprint -b aln/*.dedup.bam -o figure/fingerprint.pdf"), SH("wc -l peaks/*.narrowPeak")]),
    "atacseq_sh": dict(
        var=None,
        steps=[
            BOWTIE_IDX, FASTQC, FASTP,
            SH("bowtie2 -p @n@ --very-sensitive -X 2000 -x @g@/bt2 -1 trim/@s@_R1.fq.gz -2 trim/@s@_R2.fq.gz | samtools view -b - | samtools sort -o aln/@s@.bam -"),
            SH("samtools index aln/@s@.bam"),
            SH("samtools idxstats aln/@s@.bam | grep chrM", opt=True),
            SH("samtools view -b -q @n@ aln/@s@.bam chr1 chr2 chr3 chr4 chr5 > aln/@s@.noM.bam"),
            PICARD_MD,
            SH("alignmentSieve -b aln/@s@.dedup.bam --ATACshift -o aln/@s@.shift.bam -p @n@"),
            SH("macs2 callpeak -t aln/@s@.shift.bam -f BAMPE -g hs --nomodel --shift -100 --extsize 200 -n @s@ --outdir peaks/",
               alt=["macs3 callpeak -t aln/@s@.shift.bam -f BAMPE -g hs --nomodel --shift -100 --extsize 200 -n @s@ --outdir peaks/"]),
            SH("bamCoverage -b aln/@s@.shift.bam -o bw/@s@.bw --normalizeUsing CPM -p @n@"),
            SH("computeMatrix reference-point -S bw/@s@.bw -R @g@/tss.bed -a 2000 -b 2000 -o mat/@s@.gz\nplotProfile -m mat/@s@.gz -out figure/@s@_tss.pdf", opt=True),
        ],
        explore=[SH("bedtools intersect -a peaks/@s@_peaks.narrowPeak -b @g@/blacklist.bed -v > peaks/@s@.clean.bed"),
                 SH("samtools view -c aln/@s@.shift.bam"), SH("ataqv --peak-file peaks/@s@_peaks.narrowPeak human aln/@s@.dedup.bam")]),
    "gwas_plink_mixed": dict(
        var="gwas",
        steps=[
            SH("plink --bfile @d@/cohort --missing --out qc/miss", opt=True),
            SH("plink --bfile @d@/cohort --geno @f@ --mind @f@ --maf @f@ --hwe 1e-6 --make-bed --out qc/cohort_qc"),
            SH("plink --bfile qc/cohort_qc --indep-pairwise 50 5 0.2 --out qc/prune"),
            SH("plink --bfile qc/cohort_qc --extract qc/prune.prune.in --pca 10 --out qc/pca"),
            SH("plink --bfile qc/cohort_qc --covar qc/pca.eigenvec --logistic hide-covar --out gwas/assoc",
               alt=["plink2 --bfile qc/cohort_qc --covar qc/pca.eigenvec --glm hide-covar --out gwas/assoc"]),
            R('gwas <- utils::read.table("gwas/assoc.assoc.logistic", header = TRUE)\nqqman::manhattan(gwas, chr = "CHR", bp = "BP", p = "P", snp = "SNP")'),
            R("qqman::qq(gwas$P)", opt=True),
        ],
        explore=[SH("plink --bfile qc/cohort_qc --freq --out qc/freq"), R("head(gwas[order(gwas$P), ])")]),
    "popstruct_plink_mixed": dict(
        var="pcs",
        steps=[
            SH("plink --bfile @d@/cohort --geno @f@ --maf @f@ --make-bed --out qc/cohort_qc"),
            SH("plink --bfile qc/cohort_qc --indep-pairwise 50 10 0.1 --out qc/prune"),
            SH("plink --bfile qc/cohort_qc --extract qc/prune.prune.in --make-bed --out qc/pruned"),
            SH("plink --bfile qc/pruned --pca 20 --out qc/pca"),
            SH("for K in 2 3 4 5; do admixture --cv qc/pruned.bed $K -j@n@ | tee logs/admix_$K.log; done"),
            R('pcs <- utils::read.table("qc/pca.eigenvec")\np <- ggplot2::ggplot(pcs, ggplot2::aes(V3, V4)) + ggplot2::geom_point()\nggplot2::ggsave("figure/pca.pdf", p)'),
            R('q <- utils::read.table("qc/pruned.3.Q")\nbarplot(t(as.matrix(q)), col = grDevices::rainbow(3), border = NA)'),
        ],
        explore=[SH("grep CV logs/admix_*.log"), SH("plink --bfile qc/pruned --genome --out qc/ibd")]),
    "sra_download_sh": dict(
        var=None,
        steps=[
            SH("prefetch @S@ -O sra/"),
            SH("fasterq-dump sra/@S@/@S@.sra --split-files -e @n@ -O fastq/", alt=["fastq-dump --split-3 --gzip -O fastq/ sra/@S@/@S@.sra"]),
            SH("pigz -p @n@ fastq/@S@_*.fastq", alt=["gzip fastq/@S@_*.fastq"]),
            SH("md5sum fastq/*.gz > fastq/md5.txt", opt=True),
            SH("fastqc -t @n@ -o qc/ fastq/@S@_1.fastq.gz fastq/@S@_2.fastq.gz"),
            MULTIQC,
        ],
        explore=[SH("vdb-validate sra/@S@"), SH("seqkit stats fastq/*.gz")]),
    "metagenome_sh": dict(
        var=None,
        steps=[
            FASTP,
            SH("bowtie2 -p @n@ -x @g@/human -1 trim/@s@_R1.fq.gz -2 trim/@s@_R2.fq.gz --un-conc-gz host_removed/@s@_R%.fq.gz -S /dev/null"),
            SH("kraken2 --db @g@/k2db --paired --threads @n@ --report kraken/@s@.report --output kraken/@s@.out host_removed/@s@_R1.fq.gz host_removed/@s@_R2.fq.gz"),
            SH("bracken -d @g@/k2db -i kraken/@s@.report -o bracken/@s@.tsv -r 150 -l S"),
            SH("combine_bracken_outputs.py --files bracken/*.tsv -o bracken/all.tsv", opt=True),
            SH("ktImportTaxonomy -o krona/@s@.html kraken/@s@.out", opt=True),
        ],
        explore=[SH("head -n 30 kraken/@s@.report"), SH("seqkit stats host_removed/*.fq.gz")]),
    # ---------------------------------------------------------- trivial --
    # Short "workflows" behind trivial Findings (a count, a mean, a quick
    # histogram). Repeats of these should NOT produce a save-as-skill suggestion.
    "trivial_mean_py": dict(
        imports=[("pandas", "pd")], var="df", trivial=True,
        steps=[P('df = pd.read_csv("@d@/@s@.csv")'), P('df["value"].mean()')],
        explore=[P("df.columns")]),
    "trivial_hist_py": dict(
        imports=[("pandas", "pd"), ("matplotlib.pyplot", "plt")], var="df", trivial=True,
        steps=[P('df = pd.read_csv("@d@/@s@.csv")'), P('plt.hist(df["value"], bins=@n@)\nplt.savefig("figure/hist_@s@.png")')],
        explore=[P("df.dtypes")]),
    "trivial_count_sh": dict(
        var=None, trivial=True,
        steps=[SH("zcat @d@/@s@_R1.fastq.gz | wc -l", alt=["gunzip -c @d@/@s@_R1.fastq.gz | wc -l"]),
               SH("grep -c '>' @g@/genome.fa", opt=True)],
        explore=[SH("ls -lh @d@")]),
    "trivial_table_r": dict(
        var="df", trivial=True,
        steps=[R('df <- utils::read.csv("@d@/@s@.csv")'), R("table(df$group)\nmean(df$value)")],
        explore=[R("names(df)")]),
}
TRIVIAL = {f for f, spec in FAMILIES.items() if spec.get("trivial")}

# Hard negatives: related but different workflows (many shared tokens).
RELATED = [
    ("scrna_qc_py", "scrna_cluster_py"),     # QC is a sub-workflow of clustering
    ("scrna_qc_r", "scrna_cluster_r"),
    ("bulk_de_deseq2_r", "bulk_de_edger_r"),  # same loading, different DE engine
    ("bulk_de_deseq2_r", "rnaseq_salmon_mixed"),
    ("bulk_de_pandas_py", "plot_volcano_py"),
    ("bulk_de_pandas_py", "plot_heatmap_py"),
    ("plot_volcano_py", "plot_heatmap_py"),   # two plots over the same loading code
    ("plot_box_r", "plot_scatter_r"),
    ("rnaseq_align_sh", "rnaseq_salmon_mixed"),
    ("rnaseq_align_sh", "variant_call_sh"),
    ("variant_call_sh", "chipseq_sh"),
    ("variant_call_sh", "atacseq_sh"),
    ("chipseq_sh", "atacseq_sh"),             # nearly the same tools; differ in flags/one step
    ("gwas_plink_mixed", "popstruct_plink_mixed"),
    ("sra_download_sh", "rnaseq_align_sh"),
    ("metagenome_sh", "chipseq_sh"),
    ("metagenome_sh", "atacseq_sh"),
    ("scrna_qc_py", "scrna_qc_r"),            # same workflow, other language
    ("trivial_hist_py", "plot_volcano_py"),
    ("trivial_mean_py", "plot_heatmap_py"),
]
SUBWORKFLOW = {("scrna_qc_py", "scrna_cluster_py"), ("scrna_qc_r", "scrna_cluster_r")}

LANG = {}
for _f, _spec in FAMILIES.items():
    kinds = {s["k"] for s in _spec["steps"]}
    LANG[_f] = "mixed" if len(kinds) > 1 else {"py": "python", "r": "R", "shell": "shell"}[kinds.pop()]
