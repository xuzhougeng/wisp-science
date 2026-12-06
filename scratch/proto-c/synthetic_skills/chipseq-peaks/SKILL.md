---
name: chipseq-peaks
description: SYNTHETIC test skill. ChIP-seq alignment, duplicate removal, peak calling and signal tracks.
---

# ChIP-seq peaks

## Align

```bash
bowtie2 -p 8 -x ref/bt2/genome -U fastq/${S}.fastq.gz 2> logs/${S}.bt2.log \
  | samtools view -b -q 30 - | samtools sort -o bam/${S}.bam -
samtools index bam/${S}.bam
```

## Remove duplicates and blacklist

```bash
samtools markdup -r bam/${S}.bam bam/${S}.dedup.bam
samtools index bam/${S}.dedup.bam
bedtools intersect -v -abam bam/${S}.dedup.bam -b ref/blacklist.bed > bam/${S}.clean.bam
```

## Peaks

```bash
macs3 callpeak -t bam/${S}.clean.bam -c bam/${INPUT}.clean.bam -f BAM -g hs -n ${S} --outdir peaks -q 0.01
```

## Signal and profiles

```bash
bamCoverage -b bam/${S}.clean.bam -o bigwig/${S}.bw --normalizeUsing CPM --binSize 10
computeMatrix reference-point -S bigwig/${S}.bw -R ref/genes.bed -a 3000 -b 3000 -o matrix/${S}.gz
plotHeatmap -m matrix/${S}.gz -out figures/${S}.heatmap.pdf
```
