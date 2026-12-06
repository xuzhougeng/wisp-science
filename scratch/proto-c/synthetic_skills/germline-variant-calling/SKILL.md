---
name: germline-variant-calling
description: SYNTHETIC test skill. Germline short-variant calling with BWA and GATK best practices.
---

# Germline variant calling

## Reference preparation (once)

```bash
bwa index ref/genome.fa
samtools faidx ref/genome.fa
gatk CreateSequenceDictionary -R ref/genome.fa
```

## Align and sort

```bash
bwa mem -t 16 -R "@RG\tID:${SAMPLE}\tSM:${SAMPLE}\tPL:ILLUMINA" ref/genome.fa \
  fastq/${SAMPLE}_R1.fastq.gz fastq/${SAMPLE}_R2.fastq.gz \
  | samtools sort -@ 8 -o bam/${SAMPLE}.sorted.bam -
samtools index bam/${SAMPLE}.sorted.bam
```

## Duplicates and BQSR

```bash
gatk MarkDuplicates -I bam/${SAMPLE}.sorted.bam -O bam/${SAMPLE}.md.bam -M qc/${SAMPLE}.md.txt
gatk BaseRecalibrator -I bam/${SAMPLE}.md.bam -R ref/genome.fa --known-sites ref/dbsnp.vcf.gz -O qc/${SAMPLE}.recal
gatk ApplyBQSR -I bam/${SAMPLE}.md.bam -R ref/genome.fa --bqsr-recal-file qc/${SAMPLE}.recal -O bam/${SAMPLE}.bqsr.bam
```

## Call, genotype, filter

```bash
gatk HaplotypeCaller -R ref/genome.fa -I bam/${SAMPLE}.bqsr.bam -O gvcf/${SAMPLE}.g.vcf.gz -ERC GVCF
gatk CombineGVCFs -R ref/genome.fa --variant gvcf/a.g.vcf.gz --variant gvcf/b.g.vcf.gz -O gvcf/cohort.g.vcf.gz
gatk GenotypeGVCFs -R ref/genome.fa -V gvcf/cohort.g.vcf.gz -O vcf/cohort.vcf.gz
gatk VariantFiltration -V vcf/cohort.vcf.gz --filter-expression "QD < 2.0 || FS > 60.0" --filter-name hard -O vcf/cohort.filt.vcf.gz
bcftools stats vcf/cohort.filt.vcf.gz > qc/cohort.stats
```
