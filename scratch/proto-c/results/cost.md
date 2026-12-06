# Prototype C — costs (CPython 3.12, Apple silicon, single thread)

## Tokenizing one Step (synthetic corpus seed 2)

| kind | n | median | p90 | max |
|---|---|---|---|---|
| py | 734 | 21 µs | 60 µs | 160 µs |
| shell | 855 | 16 µs | 30 µs | 291 µs |
| r (parse+getParseData in one R process) | 900 | 150 µs | 150 µs | 600 µs |

Rscript start-up alone: 76 ms (paid once per batch here; zero inside a running R kernel).

## Fingerprint

- n-grams (1+2) hashed to u64: 11.9 µs per recipe; median 30 n-grams → 240 bytes per recipe.

## Lookup of one new recipe against N stored (weighted Jaccard, best match)

| N | brute force | inverted index | median candidates scored | distinct n-grams | postings | index size (est.) | fingerprints |
|---|---|---|---|---|---|---|---|
| 100 | 0.07 ms | 0.02 ms | 98 | 1757 | 2900 | 46 KiB | 23 KiB |
| 1000 | 0.65 ms | 0.11 ms | 984 | 12967 | 30799 | 374 KiB | 241 KiB |
| 10000 | 6.31 ms | 1.05 ms | 9780 | 76083 | 301712 | 2665 KiB | 2357 KiB |
